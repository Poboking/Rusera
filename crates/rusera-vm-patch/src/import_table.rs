//! Kotlin→Rust 移植：`patch/ExternalImportTable.kt`。
//!
//! 外部导入解析表（M2-1 Linker 核心裁决面之一，ABI-4/7）。Module 容器里 `_CALL.a < 0` 是
//! 外部导入哨兵：`extIdx = -(a+1)` 指向本 Package `externalCalls` 的**列表下标**；链接期把
//! 每个导入回填成 LSC 胜者物理下标后，运行期再也看不到负哨兵。
//!
//! 两阶段绑定：① `ModuleLinkOrder.plan` 定序 → ② 编译产物拼物理函数表 → ③ LSC 胜者表 →
//! ④ 本类按 LSC 解析导入。导入绑定**最终胜者**（受 dispatch 影响），与依赖顺序无关。
//!
//! fail-closed 形状判据（任一条整组拒绝）：导入名空白、同 Package 内忽略大小写重复、
//! 同一 packageId 在组合里出现两次。未解析导入（S9 改判）**不整组拒绝**：记入
//! [`PackageImports::unresolved`] + diagnostics，链接器改写缺名残桩。
//!
//! 与 Kotlin 的差异（注入缝）：`SymbolCatalog`（kernel LSC）以 `winner_index_of` /
//! `event_members_of` 两个闭包注入；`ModuleDescriptor.externalCalls` 以 `(packageId, Vec<String>)`
//! 最小输入承接。
//!
//! 与 Kotlin 的有意偏离（已核 `ExternalImportTable.kt:65-68`）：Kotlin `entryAt` 首支
//! `if (extIdx in imports.indices) return imports[extIdx]` 用的是**过滤后已解析列表位置**而非
//! `importIndex`，未解析槽穿插在已解析槽之间时会错配/越界；本移植按 KDoc 声明的不变量
//! （「importIndex 就是哨兵解码出的 extIdx」「两段合起来覆盖 externalCalls 全部槽位」）
//! 统一按 `import_index` 在已解析/未解析两段查找。
//!
//! 锚：`ExternalImportTable.kt:38-174`（表/包/resolve）、`:178-188`（异常）。

use std::collections::{HashMap, HashSet};

use crate::call_relocation::{ImportEntryView, ImportTableView};

/// 一条已解析导入：原文名、归一键、哨兵槽位、LSC 胜者物理下标（`ExternalImportTable.kt:84-89`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedImport {
    pub name: String,
    pub key: String,
    pub import_index: i32,
    pub physical_index: i32,
}

/// 一条未解析导入（S9 改判，`ExternalImportTable.kt:95-100`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedImport {
    pub name: String,
    pub key: String,
    pub import_index: i32,
    pub reason: String,
}

/// 一个 Package 的外部导入序（= `externalCalls` 列表序，即哨兵下标序，
/// `ExternalImportTable.kt:42-69`）。
#[derive(Debug, Clone)]
pub struct PackageImports {
    pub package_id: String,
    /// 按 `externalCalls` 列表序；`import_index` 即哨兵解码出的 extIdx（已解析段）。
    pub imports: Vec<ResolvedImport>,
    /// 未解析段（S9）：链接器据此合成缺名残桩；运行期不可见。
    pub unresolved: Vec<UnresolvedImport>,
    /// 大写归一键 → `imports` 列表位置（`associateBy { it.key }`）。
    by_key: HashMap<String, usize>,
    /// extIdx → 已解析段位置；`_CALL` 热路径 O(1) 查询。
    resolved_by_index: HashMap<i32, usize>,
    /// extIdx → 未解析段位置。
    unresolved_by_index: HashMap<i32, usize>,
}

impl PackageImports {
    pub fn new(
        package_id: impl Into<String>,
        imports: Vec<ResolvedImport>,
        unresolved: Vec<UnresolvedImport>,
    ) -> Self {
        let mut by_key = HashMap::with_capacity(imports.len() * 2);
        let mut resolved_by_index = HashMap::with_capacity(imports.len() * 2);
        for (idx, imp) in imports.iter().enumerate() {
            by_key.insert(imp.key.clone(), idx);
            resolved_by_index.insert(imp.import_index, idx);
        }
        let mut unresolved_by_index = HashMap::with_capacity(unresolved.len() * 2);
        for (idx, imp) in unresolved.iter().enumerate() {
            unresolved_by_index.insert(imp.import_index, idx);
        }
        Self {
            package_id: package_id.into(),
            imports,
            unresolved,
            by_key,
            resolved_by_index,
            unresolved_by_index,
        }
    }

    /// 原文名（忽略大小写）→ 解析结果；未声明导入 = `None`（`ExternalImportTable.kt:56`）。
    pub fn import_of(&self, name: &str) -> Option<&ResolvedImport> {
        self.by_key
            .get(&rusera_vm_ir::java_unicode_upper::uppercase_str(name))
            .and_then(|&idx| self.imports.get(idx))
    }

    /// 链接器回填用：extIdx → 物理下标（按哨兵序，`ExternalImportTable.kt:59`）。
    pub fn physical_indices(&self) -> Vec<i32> {
        self.imports.iter().map(|i| i.physical_index).collect()
    }

    /// 哨兵解码 extIdx → 任一表条目（[`crate::call_relocation::CallOutcome`] 用）。
    ///
    /// 按 `import_index` 在已解析/未解析两段统一查找（见模块头「语义修正」）；越域 = `None`。
    pub fn entry_at(&self, ext_idx: i32) -> Option<ImportEntryView<'_>> {
        if let Some(&idx) = self.resolved_by_index.get(&ext_idx) {
            let imp = &self.imports[idx];
            return Some(ImportEntryView::Resolved {
                name: &imp.name,
                import_index: imp.import_index,
                physical_index: imp.physical_index,
            });
        }
        self.unresolved_by_index.get(&ext_idx).map(|&idx| {
            let u = &self.unresolved[idx];
            ImportEntryView::Unresolved {
                name: &u.name,
                import_index: u.import_index,
                reason: &u.reason,
            }
        })
    }
}

impl ImportTableView for PackageImports {
    fn entry_at(&self, ext_idx: i32) -> Option<ImportEntryView<'_>> {
        PackageImports::entry_at(self, ext_idx)
    }

    fn entry_count(&self) -> usize {
        self.imports.len() + self.unresolved.len()
    }

    fn entries(&self) -> Result<Vec<ImportEntryView<'_>>, String> {
        Ok(self
            .imports
            .iter()
            .map(|i| ImportEntryView::Resolved {
                name: &i.name,
                import_index: i.import_index,
                physical_index: i.physical_index,
            })
            .chain(self.unresolved.iter().map(|u| ImportEntryView::Unresolved {
                name: &u.name,
                import_index: u.import_index,
                reason: &u.reason,
            }))
            .collect())
    }
}

/// 外部导入表（`ExternalImportTable.kt:38-40`）；`by_package` 保链接序。
#[derive(Debug, Clone, Default)]
pub struct ExternalImportTable {
    by_package: HashMap<String, PackageImports>,
    order: Vec<String>,
}

impl ExternalImportTable {
    /// 包键统一走 NamePolicy（trim + Unicode uppercase），原始 packageId 仅作展示/顺序。
    fn package_key(package_id: &str) -> String {
        crate::model::NamePolicy::canonical(package_id)
    }

    /// 组合里的 packageId 集合（链接序，`ExternalImportTable.kt:102`）。
    pub fn package_ids(&self) -> Vec<&str> {
        self.order.iter().map(String::as_str).collect()
    }

    pub fn imports_of(&self, package_id: &str) -> Option<&PackageImports> {
        self.by_package.get(&Self::package_key(package_id))
    }

    /// 原文名（忽略大小写）→ 胜者物理下标；未声明导入或未知包 = `None`
    /// （`ExternalImportTable.kt:107-108`）。
    pub fn physical_index_of(&self, package_id: &str, name: &str) -> Option<i32> {
        self.by_package
            .get(&Self::package_key(package_id))
            .and_then(|p| p.import_of(name))
            .map(|i| i.physical_index)
    }

    /// 原文名（忽略大小写）→ 哨兵槽位；未声明 = `None`（`ExternalImportTable.kt:111-112`）。
    pub fn import_index_of(&self, package_id: &str, name: &str) -> Option<i32> {
        self.by_package
            .get(&Self::package_key(package_id))
            .and_then(|p| p.import_of(name))
            .map(|i| i.import_index)
    }
}

/// 外部导入表形状病态（空白 / 重复名 / packageId 重复）——整组拒绝，不猜
/// （`ExternalImportTable.kt:178-188`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportResolutionError {
    pub package_id: String,
    pub imported_name: String,
    pub reason: String,
}

impl std::fmt::Display for ImportResolutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.imported_name.is_empty() {
            write!(f, "外部导入无法解析：[{}] —— {}", self.package_id, self.reason)
        } else {
            write!(
                f,
                "外部导入无法解析：[{}] {} —— {}",
                self.package_id, self.imported_name, self.reason
            )
        }
    }
}
impl std::error::Error for ImportResolutionError {}

/// 按 [`packages`]（**链接序**）与最终 LSC 解析全部导入（`ExternalImportTable.kt:121-173`）。
///
/// - `winner_index_of(key)`：LSC 胜者物理下标，`<0` = 无非事件胜者；
/// - `event_members_of(key)`：事件成员物理下标列表，非空 = 目标是事件（不参与覆盖）；
/// - `diagnostics`：未解析导入的告警出口（S9 改判，不拒绝）。
///
/// 缺提供者 / 事件名**不再拒绝**：记 unresolved + 告警；维持拒绝的只剩包形状病态。
pub fn resolve_external_imports<W, E>(
    packages: &[(String, Vec<String>)],
    mut winner_index_of: W,
    mut event_members_of: E,
    mut diagnostics: impl FnMut(&str),
) -> Result<ExternalImportTable, ImportResolutionError>
where
    W: FnMut(&str) -> i32,
    E: FnMut(&str) -> Vec<i32>,
{
    let mut table = ExternalImportTable::default();
    for (package_id, external_calls) in packages {
        let table_key = ExternalImportTable::package_key(package_id);
        if table.by_package.contains_key(&table_key) {
            return Err(ImportResolutionError {
                package_id: package_id.clone(),
                imported_name: String::new(),
                reason: "packageId 在链接组合里重复（导入表无法归属）".to_string(),
            });
        }
        let mut imports: Vec<ResolvedImport> = Vec::with_capacity(external_calls.len());
        let mut unresolved: Vec<UnresolvedImport> = Vec::new();
        let mut seen_keys: HashSet<String> = HashSet::with_capacity(external_calls.len() * 2);

        for (index, raw) in external_calls.iter().enumerate() {
            if raw.trim().is_empty() {
                return Err(ImportResolutionError {
                    package_id: package_id.clone(),
                    imported_name: raw.clone(),
                    reason: format!("externalCalls 第 {index} 项为空"),
                });
            }
            let key = rusera_vm_ir::java_unicode_upper::uppercase_str(raw);
            if !seen_keys.insert(key.clone()) {
                return Err(ImportResolutionError {
                    package_id: package_id.clone(),
                    imported_name: raw.clone(),
                    reason: format!("externalCalls 里重复导入同一个名字（忽略大小写键 {key}）"),
                });
            }
            let physical = winner_index_of(&key);
            if physical < 0 {
                let reason = if !event_members_of(&key).is_empty() {
                    "目标是事件（事件不参与覆盖、不进胜者表）——链接为缺名残桩，运行期按 CompatiCallEvent 配置解析（YES = 真调事件成员）".to_string()
                } else {
                    "组合里没有任何非事件函数提供这个名字（缺依赖或名字拼错）——链接为缺名残桩，执行到调用点才报错（原版 NotDefinedFunc 语义）".to_string()
                };
                unresolved.push(UnresolvedImport {
                    name: raw.clone(),
                    key: key.clone(),
                    import_index: index as i32,
                    reason: reason.clone(),
                });
                diagnostics(&format!("[{package_id}] 外部导入 {raw} 无法解析：{reason}"));
                continue;
            }
            imports.push(ResolvedImport {
                name: raw.clone(),
                key,
                import_index: index as i32,
                physical_index: physical,
            });
        }

        table
            .by_package
            .insert(table_key, PackageImports::new(package_id.clone(), imports, unresolved));
        table.order.push(package_id.clone());
    }
    Ok(table)
}
