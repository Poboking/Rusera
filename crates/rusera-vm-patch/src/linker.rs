//! 容器级模块链接器（W15-M ①）：把若干零基线 [`ModuleContainer`]（ERBM）链接成
//! [`LinkedImage`]（含 [`container::LinkedSegments`] 三段、段布局与导入解析记录）。
//!
//! # 语义锚（Kotlin 权威源，只读）
//!
//! - 容器模型与重定位机器表：[`crate::container`]，镜像
//!   `core-vm/src/jvmMain/kotlin/com/rusera/port/core/patch/ModuleContainer.kt`
//!   与 `core-vm/src/jvmMain/kotlin/com/rusera/port/core/code/OpcodeRelocation.kt`。
//! - 窗口按链接序稠密累加、溢出拒：`ModuleLinker.kt:208-241`（instrOff/longBase/
//!   stringBase/exprBase/stmtBase 累加，Int 域溢出 require）。
//! - 池引用机械平移：原始下标必须非负、`EXPR_NULLABLE` 的 -1 哨兵不平移、平移后越 Int
//!   正域拒：`ModuleLinker.kt:511-547`（shiftPoolRef :516-531、shiftIndex :540）；
//!   规约侧 `specs/erbc-format.md` §5.6b:343-351。
//! - 定序：输入枚举顺序不参与语义、缺省 packageId 规范序（`ModuleLinkOrder.kt:31,63-64`）；
//!   重复 packageId 拒（`:116-120`）；requires 硬依赖缺包拒（`:53,157`）；
//!   loadAfter 软序缺包忽略（`:59,166-168`）；Kahn 就绪优先级与依赖环拒（`:220-241`）。
//! - `_CALL.a` 的 super/外部导入语义决议在 kernel 侧 `CallRelocation.kt:8-43`
//!   （四来源判序、外部哨兵 → LSC 胜者物理下标、S9 缺名残桩），依赖
//!   `SymbolCatalog`/`ExternalImportTable`，**不在本 compat crate**。
//!
//! # 边界（如实登记）
//!
//! 本链接器只在 ERBM 容器模型上做：确定性基址分配、导入名到模块导出符号的解析、
//! 池重定位的机械应用与容器三段产出；**不构造 kernel `Program`、不执行 ERB**。
//! `FUNCTION` 类重定位（`_CALL.a`）在本层只做容器内确定性折算（模块内下标加函数窗基址、
//! 外部导入哨兵解析到提供者函数窗序号）；super 哨兵因缺 kernel superChain 无法决议，
//! 一律 fail-closed 拒绝。kernel 侧 LSC 物理下标 / super 链 / S9 缺名残桩的最终决议
//! 归 mod 链装配接线（见交付消息「需组长接线」）。三段 blob 的容器级编码为本 crate 自定义，
//! 与 kernel `ModuleLinker` 产出的 `symbolCatalog/dispatch/eventRegistry` 字节不保证同构
//! （kernel 三段由 `Program` 装配，`ModuleContainer.kt:58-59` 明确属 M2-2 后装配边界）。

use std::collections::{BTreeMap, BTreeSet};

use crate::container::{
    self, validate_relocations, ContainerRole, ModuleContainer, PoolRef, RelocationEntry,
    CALL_SUPER_SENTINEL, IMPORT_INDEX_MAX, TRY_CALL_SUPER_SENTINEL,
};
use crate::error::{PatchError, PatchErrorKind};
use crate::le::Sink;

/// 一条指令固定 4 个 i32 字（op,a,b,c）；规约 `specs/erbc-format.md:292`。
const INSTRUCTION_WORDS: usize = 4;

/// 链接序政策。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinkOrderPolicy {
    /// 输入顺序不参与语义；按 packageId 字典序（`ModuleLinkOrder.kt:62-66` 缺省口径）。
    #[default]
    PackageId,
    /// 按 `descriptor.requires`（硬依赖）/`load_after`（软顺序）做 Kahn 拓扑；
    /// 缺硬依赖、自依赖、依赖环拒绝（`ModuleLinkOrder.kt:149-170,215-244`）。
    Dependency,
}

/// 重复导出符号处置。容器层默认 fail-closed；kernel LSC 的 MODERN 覆盖/签名闸政策待接线。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DuplicateExportPolicy {
    /// 同一符号名被多个导出（含同模块重复）声明即拒绝。
    #[default]
    Reject,
    /// 按链接序后者胜（确定性；仅容器级近似，不代表 kernel last-wins 裁决）。
    LastWins,
}

/// 单个模块的显式窗口基址（按 packageId 提供）；`None` 窗口走稠密自动累加。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleBase {
    pub code: Option<i64>,
    pub long: Option<i64>,
    pub string: Option<i64>,
    pub expr: Option<i64>,
    pub statement: Option<i64>,
    pub function: Option<i64>,
}

/// FUNCTION 重定位策略：容器级没有完整函数表，缺省严格拒绝；显式允许才产出已知近似的容器装配读数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FunctionRelocationPolicy {
    #[default]
    FailClosed,
    ContainerApproximation,
}

/// 链接选项（全部缺省 = 确定性 packageId 序、自动稠密基址、严格未知导入/重复导出拒绝）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkOptions {
    pub order: LinkOrderPolicy,
    /// 显式基址覆盖；与已分配区间重叠即拒绝（基址冲突/段重叠反例）。
    pub explicit_bases: BTreeMap<String, ModuleBase>,
    /// 组合外已知符号（base/宿主提供）；导入名命中即解析为 external，不要求模块导出。
    pub known_external_symbols: BTreeSet<String>,
    pub duplicate_exports: DuplicateExportPolicy,
    /// `_CALL.a` 的 FUNCTION 重定位缺省 fail-closed；容器级结果仅供装配/诊断，不可充当精确运行映像。
    pub function_relocations: FunctionRelocationPolicy,
}

/// 一条导入的解析记录（诊断与 ABI 指纹用；运行期不可见，对齐 kernel `ExternalImportTable`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedImport {
    pub importer: String,
    pub name: String,
    /// 提供者 packageId；组合外已知符号为 `"<external>"`。
    pub provider: String,
    /// 提供者导出的 kind 码（`ExportMeta.kind`）；外部宿主符号为 `None`。
    pub export_kind: Option<u8>,
    pub external: bool,
}

/// 单个模块在链接产物中的窗口布局（基址/计数/本模块导入解析）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleLayout {
    pub package_id: String,
    pub order_index: usize,
    pub code_base: i64,
    pub code_words: usize,
    pub long_base: i64,
    pub long_count: i32,
    pub string_base: i64,
    pub string_count: i32,
    pub expr_base: i64,
    pub expr_count: i32,
    pub statement_base: i64,
    pub statement_count: i32,
    pub function_base: i64,
    pub function_count: usize,
    pub imports: Vec<ResolvedImport>,
}

/// 链接产物：容器三段 + 布局 + 解析记录 + 重定位后的指令字流。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedImage {
    /// 可直接装进 `ModuleContainer`（LINKED_PROGRAM 态）的三段 blob。
    pub segments: container::LinkedSegments,
    /// 链接序 packageId（输入排列无关）。
    pub order: Vec<String>,
    pub layout: Vec<ModuleLayout>,
    pub resolved_imports: Vec<ResolvedImport>,
    /// 各模块重定位后指令字按链接序拼接（小端 i32 视图；与 `segments.dispatch` 同源）。
    pub relocated_code: Vec<i32>,
}

/// 容器级模块链接器（W15-M ①）。无状态，全部输入经 [`LinkOptions`] 显式传入。
#[derive(Debug, Clone, Copy, Default)]
pub struct ModuleLinker;

impl ModuleLinker {
    /// 缺省选项链接：packageId 规范序、自动稠密基址、严格拒绝未知导入与重复导出。
    pub fn link(modules: &[ModuleContainer]) -> Result<LinkedImage, PatchError> {
        Self::link_with_options(modules, LinkOptions::default())
    }

    /// 仅取三段 blob 的便捷入口（契约 §2.5.1 的 `ModuleContainer → LinkedSegments` 形态）。
    pub fn link_segments(
        modules: &[ModuleContainer],
    ) -> Result<container::LinkedSegments, PatchError> {
        Ok(Self::link(modules)?.segments)
    }

    /// 带选项链接。
    pub fn link_with_options(
        modules: &[ModuleContainer],
        options: LinkOptions,
    ) -> Result<LinkedImage, PatchError> {
        if modules.is_empty() {
            return Err(PatchError::new(
                PatchErrorKind::InvalidField,
                "modules",
                "模块集为空：base-only 组合不走容器链接器（kernel 侧 ModuleLinker.kt:150-152 同口径）",
            ));
        }
        for (i, m) in modules.iter().enumerate() {
            if m.role != ContainerRole::Module {
                return Err(PatchError::new(
                    PatchErrorKind::InvalidField,
                    format!("modules[{i}]"),
                    format!(
                        "链接器只接受 MODULE 态容器，实为 {:?}（LINKED_PROGRAM 已是链接产物）",
                        m.role
                    ),
                ));
            }
            if m.descriptor.package_id.is_empty() {
                return Err(PatchError::new(
                    PatchErrorKind::InvalidField,
                    format!("modules[{i}].packageId"),
                    "packageId 为空",
                ));
            }
            if m.pools.is_none() {
                return Err(PatchError::new(
                    PatchErrorKind::InvalidField,
                    format!("modules[{}].pools", m.descriptor.package_id),
                    "MODULE 态必须携带零基线四池（container.rs 写侧同闸）",
                ));
            }
            // 重定位机器表 + 哨兵/导入表形状在链接前再校一次（手构模型不经 decode 也能拦）。
            validate_relocations(&m.relocations)?;
            crate::container::validate_call_targets(&m.call_targets, m.imports.len())?;
            if m.imports.iter().any(|n| n.is_empty()) {
                return Err(PatchError::new(
                    PatchErrorKind::CallTarget,
                    format!("modules[{}].imports", m.descriptor.package_id),
                    "导入表含空白名（kernel ExternalImportTable 形状闸同口径）",
                ));
            }
            let mut seen = BTreeSet::new();
            for name in &m.imports {
                if !seen.insert(name.as_str()) {
                    return Err(PatchError::new(
                        PatchErrorKind::CallTarget,
                        format!("modules[{}].imports", m.descriptor.package_id),
                        format!("导入名重复：{name}"),
                    ));
                }
            }
        }

        let order = order_modules(modules, options.order)?;
        let ordered: Vec<&ModuleContainer> = order.iter().map(|&i| &modules[i]).collect();

        // 导出符号索引（先建全量，再解析导入；允许模块自供）。
        let export_index = build_export_index(&ordered, options.duplicate_exports)?;

        // 基址窗口分配（稠密累加 + 显式基址重叠/溢出闸）。
        let bases = assign_bases(&ordered, &options.explicit_bases)?;

        // 导入解析（严格未知导入拒绝；组合外已知符号走 external）。
        let mut resolved_by_module: BTreeMap<String, Vec<ResolvedImport>> = BTreeMap::new();
        let mut all_resolved: Vec<ResolvedImport> = Vec::new();
        for m in &ordered {
            let pkg = &m.descriptor.package_id;
            let mut records = Vec::with_capacity(m.imports.len());
            for name in &m.imports {
                let record = if let Some(providers) = export_index.get(name) {
                    let chosen = match options.duplicate_exports {
                        DuplicateExportPolicy::Reject => &providers[0],
                        DuplicateExportPolicy::LastWins => providers.last().expect("非空"),
                    };
                    ResolvedImport {
                        importer: pkg.clone(),
                        name: name.clone(),
                        provider: chosen.provider.clone(),
                        export_kind: Some(chosen.kind),
                        external: false,
                    }
                } else if options.known_external_symbols.contains(name) {
                    ResolvedImport {
                        importer: pkg.clone(),
                        name: name.clone(),
                        provider: "<external>".to_string(),
                        export_kind: None,
                        external: true,
                    }
                } else {
                    return Err(PatchError::new(
                        PatchErrorKind::CallTarget,
                        format!("modules[{pkg}].imports"),
                        format!(
                            "未知导入符号 {name:?}：组合内无模块导出且不在 known_external_symbols（fail-closed，不猜提供者）"
                        ),
                    ));
                };
                records.push(record.clone());
                all_resolved.push(record);
            }
            resolved_by_module.insert(pkg.clone(), records);
        }

        // 逐模块重定位应用 + 指令字拼接。
        let mut relocated_code: Vec<i32> = Vec::new();
        let mut layout: Vec<ModuleLayout> = Vec::with_capacity(ordered.len());
        for (order_index, m) in ordered.iter().enumerate() {
            let pkg = &m.descriptor.package_id;
            let b = bases.get(pkg).expect("基址已分配");
            let pools = m.pools.as_ref().expect("已校验");
            let mut words = pools.code_words.clone();
            apply_relocations(
                m,
                &mut words,
                b,
                &bases,
                &export_index,
                &resolved_by_module,
                options.function_relocations,
            )?;
            relocated_code.extend_from_slice(&words);

            let imports = resolved_by_module.get(pkg).cloned().unwrap_or_default();
            layout.push(ModuleLayout {
                package_id: pkg.clone(),
                order_index,
                code_base: b.code,
                code_words: words.len(),
                long_base: b.long,
                long_count: pools.long_count,
                string_base: b.string,
                string_count: pools.string_count,
                expr_base: b.expr,
                expr_count: pools.expr_count,
                statement_base: b.statement,
                statement_count: pools.statement_count,
                function_base: b.function,
                function_count: m.exports.len(),
                imports,
            });
        }

        let segments = build_segments(&ordered, &layout, &relocated_code)?;
        let order_names = ordered
            .iter()
            .map(|m| m.descriptor.package_id.clone())
            .collect();
        Ok(LinkedImage {
            segments,
            order: order_names,
            layout,
            resolved_imports: all_resolved,
            relocated_code,
        })
    }
}

/// 窗口种类（基址分配与重叠闸的统一枚举）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum WindowKind {
    Code,
    Long,
    String,
    Expr,
    Statement,
    Function,
}

#[derive(Debug, Clone, Copy)]
struct WindowBases {
    code: i64,
    long: i64,
    string: i64,
    expr: i64,
    statement: i64,
    function: i64,
}

fn order_modules(modules: &[ModuleContainer], policy: LinkOrderPolicy) -> Result<Vec<usize>, PatchError> {
    let n = modules.len();
    // 重复 packageId 整组拒绝（ModuleLinkOrder.kt:113-124）。
    let mut seen = BTreeSet::new();
    for (i, m) in modules.iter().enumerate() {
        if !seen.insert(m.descriptor.package_id.as_str()) {
            return Err(PatchError::new(
                PatchErrorKind::InvalidField,
                "modules",
                format!(
                    "链接组合里 packageId 重复：{}（下标 {i} 与既有）",
                    m.descriptor.package_id
                ),
            ));
        }
    }
    match policy {
        LinkOrderPolicy::PackageId => {
            let mut idx: Vec<usize> = (0..n).collect();
            idx.sort_by(|&a, &b| {
                modules[a]
                    .descriptor
                    .package_id
                    .cmp(&modules[b].descriptor.package_id)
            });
            Ok(idx)
        }
        LinkOrderPolicy::Dependency => topo_order(modules),
    }
}

/// 依赖/软顺序统一委托 [`crate::link_order::ModuleLinkOrder::plan`]：
/// requires 版本语法、缺段补零、缺包/自依赖/环诊断只保留规范模型一套实现。
fn topo_order(modules: &[ModuleContainer]) -> Result<Vec<usize>, PatchError> {
    let descriptors: Vec<crate::model::ModuleDescriptor> = modules
        .iter()
        .map(|m| {
            let mut d = crate::model::ModuleDescriptor::default();
            d.package_id = m.descriptor.package_id.clone();
            d.version = m.descriptor.version.clone();
            d.requires = m.descriptor.requires.clone();
            d.load_after = m.descriptor.load_after.clone();
            d
        })
        .collect();
    let ordered = crate::link_order::ModuleLinkOrder::plan(&descriptors)
        .map_err(|e| PatchError::new(PatchErrorKind::InvalidField, "requires", e.message))?;
    let index: BTreeMap<&str, usize> = modules
        .iter()
        .enumerate()
        .map(|(i, m)| (m.descriptor.package_id.as_str(), i))
        .collect();
    ordered
        .iter()
        .map(|d| index.get(d.package_id.as_str()).copied().ok_or_else(|| {
            PatchError::new(PatchErrorKind::InvalidField, "requires", format!("规范定序返回未知包 [{}]", d.package_id))
        }))
        .collect()
}
#[derive(Debug, Clone)]
struct ExportRef {
    provider: String,
    ordinal: usize,
    kind: u8,
}

fn build_export_index(
    ordered: &[&ModuleContainer],
    policy: DuplicateExportPolicy,
) -> Result<BTreeMap<String, Vec<ExportRef>>, PatchError> {
    let mut index: BTreeMap<String, Vec<ExportRef>> = BTreeMap::new();
    for m in ordered {
        let pkg = &m.descriptor.package_id;
        for (ordinal, e) in m.exports.iter().enumerate() {
            if e.name.is_empty() {
                return Err(PatchError::new(
                    PatchErrorKind::InvalidField,
                    format!("modules[{pkg}].exports"),
                    "导出符号名为空",
                ));
            }
            let refs = index.entry(e.name.clone()).or_default();
            let duplicate = refs.iter().any(|r| r.provider == *pkg);
            if duplicate && policy == DuplicateExportPolicy::Reject {
                return Err(PatchError::new(
                    PatchErrorKind::CallTarget,
                    format!("modules[{pkg}].exports"),
                    format!("同模块导出符号重复：{}", e.name),
                ));
            }
            refs.push(ExportRef {
                provider: pkg.clone(),
                ordinal,
                kind: e.kind,
            });
        }
    }
    if policy == DuplicateExportPolicy::Reject {
        for (name, refs) in &index {
            if refs.len() > 1 {
                let providers: Vec<&str> = refs.iter().map(|r| r.provider.as_str()).collect();
                return Err(PatchError::new(
                    PatchErrorKind::CallTarget,
                    "exports",
                    format!(
                        "导出符号 {name:?} 被多个模块声明：{}（容器层 fail-closed；kernel LSC 覆盖/签名裁决待接线）",
                        providers.join(", ")
                    ),
                ));
            }
        }
    }
    Ok(index)
}

fn window_count(m: &ModuleContainer, kind: WindowKind) -> i64 {
    let p = m.pools.as_ref().expect("pools 已校验");
    match kind {
        WindowKind::Code => p.code_words.len() as i64,
        WindowKind::Long => i64::from(p.long_count),
        WindowKind::String => i64::from(p.string_count),
        WindowKind::Expr => i64::from(p.expr_count),
        WindowKind::Statement => i64::from(p.statement_count),
        WindowKind::Function => m.exports.len() as i64,
    }
}

fn explicit_base<'a>(bases: &'a ModuleBase, kind: WindowKind) -> Option<i64> {
    match kind {
        WindowKind::Code => bases.code,
        WindowKind::Long => bases.long,
        WindowKind::String => bases.string,
        WindowKind::Expr => bases.expr,
        WindowKind::Statement => bases.statement,
        WindowKind::Function => bases.function,
    }
}

fn assign_bases(
    ordered: &[&ModuleContainer],
    explicit: &BTreeMap<String, ModuleBase>,
) -> Result<BTreeMap<String, WindowBases>, PatchError> {
    let kinds = [
        WindowKind::Code,
        WindowKind::Long,
        WindowKind::String,
        WindowKind::Expr,
        WindowKind::Statement,
        WindowKind::Function,
    ];
    let mut cursor: BTreeMap<WindowKind, i64> = kinds.iter().map(|&k| (k, 0)).collect();
    let mut intervals: BTreeMap<WindowKind, Vec<(i64, i64)>> =
        kinds.iter().map(|&k| (k, Vec::new())).collect();
    let mut out: BTreeMap<String, WindowBases> = BTreeMap::new();

    for m in ordered {
        let pkg = &m.descriptor.package_id;
        let override_base = explicit.get(pkg).cloned().unwrap_or_default();
        let mut assigned = WindowBases {
            code: 0,
            long: 0,
            string: 0,
            expr: 0,
            statement: 0,
            function: 0,
        };
        for kind in kinds {
            let count = window_count(m, kind);
            let base = if let Some(b) = explicit_base(&override_base, kind) {
                if b < 0 {
                    return Err(PatchError::new(
                        PatchErrorKind::Limit,
                        format!("modules[{pkg}].explicit_bases"),
                        format!("{kind:?} 显式基址为负：{b}"),
                    ));
                }
                b
            } else {
                *cursor.get(&kind).expect("cursor 已初始化")
            };
            let end = base.checked_add(count).ok_or_else(|| {
                PatchError::new(
                    PatchErrorKind::Limit,
                    format!("modules[{pkg}]"),
                    format!("{kind:?} 基址 {base} + 计数 {count} 溢出 i64"),
                )
            })?;
            if end > i64::from(i32::MAX) {
                return Err(PatchError::new(
                    PatchErrorKind::Limit,
                    format!("modules[{pkg}]"),
                    format!("{kind:?} 窗口末端 {end} 越 i32 正域（kernel ModuleLinker.kt:235-241 同闸）"),
                ));
            }
            // 重叠/基址冲突：与同窗口已分配区间相交即拒（显式基址撞车的反例）。
            for &(prev_start, prev_end) in intervals.get(&kind).expect("intervals 已初始化") {
                if base < prev_end && prev_start < end {
                    return Err(PatchError::new(
                        PatchErrorKind::Limit,
                        format!("modules[{pkg}].{kind:?}"),
                        format!(
                            "段重叠/基址冲突：本模块 [{base},{end}) 与已分配区间 [{prev_start},{prev_end}) 相交"
                        ),
                    ));
                }
            }
            intervals.get_mut(&kind).expect("intervals").push((base, end));
            cursor.insert(kind, cursor[&kind].max(end));
            match kind {
                WindowKind::Code => assigned.code = base,
                WindowKind::Long => assigned.long = base,
                WindowKind::String => assigned.string = base,
                WindowKind::Expr => assigned.expr = base,
                WindowKind::Statement => assigned.statement = base,
                WindowKind::Function => assigned.function = base,
            }
        }
        out.insert(pkg.clone(), assigned);
    }
    Ok(out)
}

/// 池引用机械平移（ModuleLinker.kt:540-547 的容器级口径）。
fn shift_pool_index(
    raw: i32,
    base: i64,
    count: i64,
    pool: &str,
    where_: &str,
) -> Result<i32, PatchError> {
    if raw < 0 {
        return Err(PatchError::new(
            PatchErrorKind::Relocation,
            where_,
            format!("{pool} 引用下标 {raw} 为负——病态产物（机械平移前必须非负）"),
        ));
    }
    let r = i64::from(raw);
    if r >= count {
        return Err(PatchError::new(
            PatchErrorKind::Relocation,
            where_,
            format!("{pool} 引用下标 {raw} 越出模块零基线池（count={count}）"),
        ));
    }
    let shifted = base + r;
    if shifted > i64::from(i32::MAX) {
        return Err(PatchError::new(
            PatchErrorKind::Relocation,
            where_,
            format!("{pool} 平移后越 Int 正域：{raw} + {base} = {shifted}"),
        ));
    }
    Ok(shifted as i32)
}

fn apply_relocations(
    m: &ModuleContainer,
    words: &mut [i32],
    bases: &WindowBases,
    all_bases: &BTreeMap<String, WindowBases>,
    export_index: &BTreeMap<String, Vec<ExportRef>>,
    resolved_by_module: &BTreeMap<String, Vec<ResolvedImport>>,
    function_relocations: FunctionRelocationPolicy,
) -> Result<(), PatchError> {
    let pkg = &m.descriptor.package_id;
    let pools = m.pools.as_ref().expect("pools 已校验");
    let resolved = resolved_by_module.get(pkg).cloned().unwrap_or_default();
    if words.len() % INSTRUCTION_WORDS != 0 {
        return Err(PatchError::new(
            PatchErrorKind::Relocation,
            pkg.clone(),
            format!("指令流 {} 字不是 4 字对齐", words.len()),
        ));
    }

    for (i, r) in m.relocations.iter().enumerate() {
        let where_ = format!("modules[{pkg}].relocations[{i}]");
        if r.pc < 0 {
            return Err(PatchError::new(
                PatchErrorKind::Relocation,
                where_,
                format!("pc={} 为负", r.pc),
            ));
        }
        let instr_start = (r.pc as usize).checked_mul(INSTRUCTION_WORDS).ok_or_else(|| PatchError::new(
            PatchErrorKind::Relocation,
            where_.clone(),
            format!("pc={} 指令字偏移乘法溢出 usize", r.pc),
        ))?;
        let instr_end = instr_start.checked_add(INSTRUCTION_WORDS);
        if !matches!(instr_end, Some(end) if end <= words.len()) {
            return Err(PatchError::new(
                PatchErrorKind::Relocation,
                where_,
                format!(
                    "pc={} 指令字越界（指令流 {} 字，pc×4+4={}）",
                    r.pc,
                    words.len(),
                    instr_end.map_or(u64::MAX, |v| v as u64)
                ),
            ));
        }
        if r.slot > 2 {
            return Err(PatchError::new(
                PatchErrorKind::Relocation,
                where_,
                format!("操作数槽 {} 非法", r.slot),
            ));
        }
        let actual_op = words[instr_start];
        if actual_op != i32::from(r.opcode) {
            return Err(PatchError::new(
                PatchErrorKind::Relocation,
                where_,
                format!(
                    "pc={} 实际操作码 {actual_op} 与重定位表声明 opcode={} 不符",
                    r.pc, r.opcode
                ),
            ));
        }
        let word_idx = instr_start + 1 + usize::from(r.slot);
        let raw = words[word_idx];
        let shifted = match r.category {
            PoolRef::None => raw,
            PoolRef::Constant => shift_pool_index(
                raw,
                bases.long,
                i64::from(pools.long_count),
                "常量池",
                &where_,
            )?,
            PoolRef::Str => shift_pool_index(
                raw,
                bases.string,
                i64::from(pools.string_count),
                "字符串池",
                &where_,
            )?,
            PoolRef::Expr => shift_pool_index(
                raw,
                bases.expr,
                i64::from(pools.expr_count),
                "表达式池",
                &where_,
            )?,
            PoolRef::ExprNullable => {
                // _RETF.a 的 -1 = NONE_REF 哨兵，不平移（ModuleLinker.kt:529-530）。
                if raw == -1 {
                    raw
                } else {
                    shift_pool_index(
                        raw,
                        bases.expr,
                        i64::from(pools.expr_count),
                        "表达式池(可空)",
                        &where_,
                    )?
                }
            }
            PoolRef::Statement => shift_pool_index(
                raw,
                bases.statement,
                i64::from(pools.statement_count),
                "语句池",
                &where_,
            )?,
            PoolRef::Function => {
                if function_relocations == FunctionRelocationPolicy::FailClosed {
                    let detail = if raw == CALL_SUPER_SENTINEL || raw == TRY_CALL_SUPER_SENTINEL {
                        "CALL_SUPER/TRY_CALL_SUPER 哨兵无法在容器级决议（缺 kernel SymbolCatalog superChain）；即使显式 ContainerApproximation 也不放宽此拒绝".to_string()
                    } else {
                        format!("FUNCTION(_CALL.a={raw}) 需完整程序函数表与导入决议，容器级无法精确重定位；请先走程序级链接器，或显式选择 FunctionRelocationPolicy::ContainerApproximation（仅装配近似，不可作精确执行映像）")
                    };
                    return Err(PatchError::new(
                        PatchErrorKind::Relocation,
                        where_.clone(),
                        detail,
                    ));
                }
                // 显式 opt-in 的容器级装配近似（模块内下标加导出窗基址、外部导入解析到提供者窗）。
                apply_function_relocation(
                    r,
                    raw,
                    m,
                    bases,
                    all_bases,
                    export_index,
                    &resolved,
                    &where_,
                )?
            }
        };
        words[word_idx] = shifted;
    }
    Ok(())
}

fn apply_function_relocation(
    _r: &RelocationEntry,
    raw: i32,
    m: &ModuleContainer,
    bases: &WindowBases,
    all_bases: &BTreeMap<String, WindowBases>,
    export_index: &BTreeMap<String, Vec<ExportRef>>,
    resolved: &[ResolvedImport],
    where_: &str,
) -> Result<i32, PatchError> {
    if raw >= 0 {
        let count = m.exports.len() as i64;
        if i64::from(raw) >= count {
            return Err(PatchError::new(
                PatchErrorKind::Relocation,
                where_,
                format!("模块内函数下标 {raw} 越出导出函数窗（count={count}）"),
            ));
        }
        let shifted = bases.function + i64::from(raw);
        if shifted > i64::from(i32::MAX) {
            return Err(PatchError::new(
                PatchErrorKind::Relocation,
                where_,
                format!("函数下标平移后越 Int 正域：{raw} + {} = {shifted}", bases.function),
            ));
        }
        return Ok(shifted as i32);
    }
    if raw == CALL_SUPER_SENTINEL || raw == TRY_CALL_SUPER_SENTINEL {
        return Err(PatchError::new(
            PatchErrorKind::Relocation,
            where_,
            "CALL_SUPER/TRY_CALL_SUPER 哨兵在容器级链接器无法决议：缺 kernel SymbolCatalog superChain（CallRelocation.kt:71-83）；需组长接线 kernel 链接器",
        ));
    }
    // 外部导入哨兵：extIdx = -(raw+1)（container.rs validate_call_targets 同公式）。
    let ext_idx = -(i64::from(raw) + 1);
    if ext_idx < 0 || ext_idx > IMPORT_INDEX_MAX {
        return Err(PatchError::new(
            PatchErrorKind::CallTarget,
            where_,
            format!("_CALL.a={raw} 解出 extIdx={ext_idx} 越域"),
        ));
    }
    let ext_idx_usize = ext_idx as usize;
    if ext_idx_usize >= m.imports.len() {
        return Err(PatchError::new(
            PatchErrorKind::CallTarget,
            where_,
            format!(
                "外部引用 extIdx={ext_idx} 越出 imports 表（{} 项）",
                m.imports.len()
            ),
        ));
    }
    let name = &m.imports[ext_idx_usize];
    let record = resolved
        .iter()
        .find(|r| r.name == *name)
        .ok_or_else(|| {
            PatchError::new(
                PatchErrorKind::CallTarget,
                where_,
                format!("导入 {name:?} 未解析却进入 FUNCTION 重定位"),
            )
        })?;
    if record.external {
        return Err(PatchError::new(
            PatchErrorKind::CallTarget,
            where_,
            format!(
                "导入 {name:?} 解析到组合外宿主符号，容器级无函数物理下标；需 kernel CallRelocation 接线"
            ),
        ));
    }
    let providers = export_index
        .get(name)
        .ok_or_else(|| PatchError::new(PatchErrorKind::CallTarget, where_, format!("导出索引缺 {name:?}")))?;
    let provider = providers
        .iter()
        .find(|e| e.provider == record.provider)
        .ok_or_else(|| {
            PatchError::new(
                PatchErrorKind::CallTarget,
                where_,
                format!(
                    "导入 {name:?} 的解析提供者 {:?} 不在导出索引候选中（拒绝回退到其它提供者）",
                    record.provider
                ),
            )
        })?;
    let provider_base = all_bases
        .get(&record.provider)
        .map(|b| b.function)
        .ok_or_else(|| {
            PatchError::new(
                PatchErrorKind::CallTarget,
                where_,
                format!("提供者 {} 不在链接组合基址表中", record.provider),
            )
        })?;
    // 容器级近似：提供者函数窗基址 + 导出序号。容器级链接器不持有最终 LSC 目录，无法在此
    // 复刻 kernel 的 LSC 胜者物理下标（权威口径见 CallRelocation.kt:14、ModuleLinker.kt:390
    // rewriteModuleInstructions）；该近似是容器级装配的已知设计边界，非待修 bug。程序级链接器
    // （program_module_linker + resolve_external_imports）才做最终 LSC 物理绑定。
    let shifted = provider_base + provider.ordinal as i64;
    if shifted > i64::from(i32::MAX) {
        return Err(PatchError::new(
            PatchErrorKind::Relocation,
            where_,
            format!("外部函数下标平移后越 Int 正域：{shifted}"),
        ));
    }
    Ok(shifted as i32)
}

fn build_segments(
    ordered: &[&ModuleContainer],
    layout: &[ModuleLayout],
    relocated_code: &[i32],
) -> Result<container::LinkedSegments, PatchError> {
    // dispatch：重定位后指令字流（小端 i32）。
    let mut dispatch = Sink::new();
    for &w in relocated_code {
        dispatch.i32(w);
    }

    // symbol_catalog：确定性容器级符号目录（模块导出 + 导入解析）。
    let mut catalog = Sink::new();
    catalog.u32(ordered.len() as u32);
    for (mi, m) in ordered.iter().enumerate() {
        let pkg = &m.descriptor.package_id;
        catalog.str(pkg)?;
        catalog.u32(m.exports.len() as u32);
        for e in &m.exports {
            catalog.u8(e.kind);
            catalog.str(&e.name)?;
            catalog.str(&e.signature)?;
        }
        let imports = layout[mi].imports.len();
        catalog.u32(imports as u32);
        for r in &layout[mi].imports {
            catalog.str(&r.name)?;
            catalog.str(&r.provider)?;
            catalog.u8(u8::from(r.external));
            // 先写存在位；外部导入为 (0,0)，内部导出为 (1,kind)，kind=0xFF 不再与哨兵重叠。
            catalog.u8(u8::from(r.export_kind.is_some()));
            catalog.u8(r.export_kind.unwrap_or(0));
        }
    }

    // event_registry：各模块零基线池 blob 按链接序原样拼接（长度前缀保真）。
    let mut registry = Sink::new();
    for m in ordered {
        let blob = &m.pools.as_ref().expect("pools 已校验").pool_blob;
        registry.blob(blob).map_err(|e| PatchError::new(PatchErrorKind::Relocation, "symbolCatalog", e.to_string()))?;
    }

    Ok(container::LinkedSegments {
        symbol_catalog: catalog.into_bytes(),
        dispatch: dispatch.into_bytes(),
        event_registry: registry.into_bytes(),
    })
}
