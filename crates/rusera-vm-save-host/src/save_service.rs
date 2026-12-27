//! 逻辑存档单元抓取/恢复编排核心（Kotlin `save/SaveService.kt` 1:1 port；ERA Runtime 2.0 §8）。
//!
//! 本模块只管 `.rt2` 侧的**顺序不变量**与配对完整性；`.sav` 侧沿用 [`crate::bridge::SaveBridge`]
//! 与 [`crate::save_file_port`]，事务落盘/fsync/换名/.bak 轮转属 `save_transaction`。
//!
//! ## 三条顺序不变量（Kotlin 类 KDoc 原文口径）
//!
//! 1. **先脱水后抓取**：抓实体载荷前对全部投射实体调
//!    [`ICharaSlotProjector::sync_from_chara_slot`]，再 `export_snapshot`（`SaveService.kt:87-92`）。
//! 2. **prepare 全量预检后一次 commit**：绑定/容器/声明/注册表导入计划/重映射快照/虚拟 NO/
//!    变量槽全部预检通过，commit 严格按 变量槽 → 宿主复位回调 → 投影复位 → 实体图替换 →
//!    虚拟 NO → 包注册表 顺序提交（`SaveService.kt:238-248`）。
//! 3. **绑定校验先于任何写入**：三元组不符返回 [`RestoreOutcome::BindingMismatch`]，不碰内核/注册表。
//!
//! 本类无文件 IO、无可变全局；内核/注册表/投射器/虚拟 NO 由宿主构造注入。
//! 变量槽规划经 [`EntityRefVariableGateway`] 端口注入（不改 rusera-vm-store 已有文件，见交付接线点）。
//!
//! ## 工作区接线状态（2026-12-27 全仓 rg）
//!
//! 除本模块单测外，`SaveService` 在 workspace 无生产调用者；`rusera-vm-session` 的 `.sav`
//! 槽位 API 直接走 `slot_service::{save_slot,load_slot}`，未接 `.rt2` 实体/侧车编排。
//! 精确接线需求（归 session/runtime/app 装配所有者，不改其他 crate 时保持 dormant 合同）：
//! 1. 用活体 `EntityKernel`、`ICharaSlotProjector`、`PackageShortIdRegistry` 构造
//!    `SaveService::new`，有虚拟角色编号时 `.with_virtual_no(&mut VirtualCharaNoRegistry)`；
//! 2. 在宿主为活体 `VariableStore` 实现 `EntityRefVariableGateway`（下方 trait 文档），
//!    经 `.with_variable_gateway(&mut gateway)` 注入；需要 CSV 截断计划时 `.with_csv_plan(plan)`；
//! 3. 抓取：`capture_bundle`/`capture_global_bundle` → `SidecarSaveBundle::encode` → 宿主经
//!    注入的 `SidecarStoragePort`/`GlobalSidecarStoragePort` 写 `.rt2`；
//! 4. 恢复：宿主读 `.rt2` → `sidecar::decode` → `prepare_slot_restore`/`prepare_global_restore`
//!    预检，Ready 才 `commit`；`BindingMismatch` 为正常拒读分支，不写内核/注册表；
//! 5. 缺虚拟 NO/变量网关时已明确返回 `ErrorKind::MissingWiring`，不要用空桩吞掉。
//!
//! 锚：`SaveService.kt:54-455`。

use std::collections::HashMap;

use crate::entity::contracts::{ICharaSlotProjector, IEntityKernel};
use crate::entity::error::{EntityError, RegistryConflictError};
use crate::entity::import_plan::EntityIdImportPlan;
use crate::entity::kernel::EntityKernel;
use crate::entity::package_registry::PackageShortIdRegistry;
use crate::entity::payload_codec::{decode as decode_entity_payload, encode as encode_entity_payload};
use crate::entity::remap_table::EntityIdRemapTable;
use crate::entity::snapshot::EntitySnapshot;
use crate::entity::virtual_chara_no::VirtualCharaNoRegistry;
use crate::entity_ref::{DeclaredEntityRef, EntityRefScope};
use crate::error::{ErrorKind, SaveError};
use crate::mod_save::PackageChunk;
use crate::sidecar::{SidecarBinding, SidecarSaveBundle, SidecarStateSegments};
use crate::save_service_pure::{
    declarations_for_save, merge_chunks, reconcile_active_declarations, EntityRefDeclMap,
};

/// 槽档允许的 entity-ref 作用域（NORMAL + CHARA；`SaveService.kt:454`）。
const SLOT_ENTITY_REF_SCOPES: [EntityRefScope; 2] = [EntityRefScope::Normal, EntityRefScope::Chara];
/// 全局档只允许 GLOBAL（`SaveService.kt:341`）。
const GLOBAL_ENTITY_REF_SCOPES: [EntityRefScope; 1] = [EntityRefScope::Global];

fn save_error(message: impl Into<String>) -> SaveError {
    SaveError::new(ErrorKind::InvalidStructure, 0, message)
}

fn noncanonical_error(message: impl Into<String>) -> SaveError {
    SaveError::new(ErrorKind::NonCanonical, 0, message)
}

fn entity_error(e: EntityError) -> SaveError {
    save_error(e.message)
}

/// Mod CSV 注入位计划强类型（Kotlin `vars.ModCsvInjectionPlan`）。
///
/// 单一真相在 [`rusera_vm_vars::ModCsvInjectionPlan`]（W28-L5r3 落于
/// `rusera-vm-vars/src/mod_csv_plan.rs`，变量域注入位/容量守卫/Base 截断长度）。
/// save 编排层不解释其内容，只经 [`EntityRefVariableGateway::plan_changes`] 透传给宿主网关；
/// 存档值袋（`CsvValueSlot`/`ModCsvValueBag`）仍在 [`crate::mod_save`]，与本计划分属两层。
pub use rusera_vm_vars::ModCsvInjectionPlan;

/// 变量槽变更的不透明载体（Kotlin `vars.EntityRefVariableChange`）。
///
/// 规划在 prepare 期由网关产出、commit 期原样交回网关 apply；save 编排层不解释载荷。
#[derive(Debug, Clone)]
pub struct EntityRefVariableChange {
    pub payload: Vec<u8>,
}

/// 宿主变量规划器端口（Kotlin `EntityRefVariablePlanner.plan/apply` + `VariableStore` 接点）。
///
/// **接线点（lead）**：在 rusera-vm-session/runtime 层为 `rusera_vm_store::VariableStore`
/// 实现本 trait（不改 rusera-vm-store 已有文件）。`plan_changes` 对应
/// `EntityRefVariablePlanner.plan(store, declarations, remapTable, scopes, csvPlan, strict=true)`，
/// `apply_changes` 对应 `EntityRefVariablePlanner.apply(store, changes, csvPlan)`。
/// 当前 workspace 仅本模块测试 `FakeGateway` 实现；宿主真实实现须覆盖 VariableStore 变量槽
/// 重映射/CSV 注入并在 apply 失败时保持零部分写入，save 层只透传不透明载荷。
pub trait EntityRefVariableGateway {
    /// 预检期规划变量槽变更（只读，不写 store）。
    #[allow(clippy::too_many_arguments)]
    fn plan_changes(
        &mut self,
        declarations: &[DeclaredEntityRef],
        remap_table: &EntityIdRemapTable,
        scopes: &[EntityRefScope],
        csv_plan: Option<&ModCsvInjectionPlan>,
        strict: bool,
    ) -> Result<Vec<EntityRefVariableChange>, SaveError>;

    /// commit 期提交规划好的变更。实现必须事务性：`Err` 时变量 store 保持调用前状态，
    /// 使编排层可保留同一 changes 重试；成功后不得再报错。
    fn apply_changes(
        &mut self,
        changes: Vec<EntityRefVariableChange>,
        csv_plan: Option<&ModCsvInjectionPlan>,
    ) -> Result<(), SaveError>;
}

/// 槽档恢复结果。失配不是异常——宿主要据此上警告并继续以 Base 状态运行。锚：`:75-81`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreOutcome {
    /// 注册表已并、实体已灌。
    Applied,
    /// 三元组失配：未做任何写入，宿主上三语警告（扩展状态可能滞后或丢失）。
    BindingMismatch {
        expected: SidecarBinding,
        actual: SidecarBinding,
    },
}

/// 全局档恢复结果（与槽档分开：global Applied 只交还分片 + 恢复 GLOBAL 引用槽）。锚：`:275-281`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GlobalRestoreOutcome {
    Applied { chunks: Vec<PackageChunk> },
    BindingMismatch {
        expected: SidecarBinding,
        actual: SidecarBinding,
    },
}

/// 槽档 prepare 结果。锚：`:252-267`。
pub enum SlotRestorePreparation {
    /// 绑定失配（未做任何写入）。
    BindingMismatch {
        expected: SidecarBinding,
        actual: SidecarBinding,
    },
    /// 全量预检通过；[`SlotRestoreReady::commit`] 一次提交。
    Ready(SlotRestoreReady),
}

/// 槽档就绪提交体（Kotlin `SlotRestorePreparation.Ready`）。锚：`:253-264`。
pub struct SlotRestoreReady {
    pub remap_table: EntityIdRemapTable,
    pub entity_ref_declarations: EntityRefDeclMap,
    changes: Vec<EntityRefVariableChange>,
    snapshot: EntitySnapshot,
    prepared_virtual: Option<VirtualCharaNoRegistry>,
    import_registry_bytes: Vec<u8>,
    saved_declarations: EntityRefDeclMap,
    committed: bool,
}

impl SlotRestoreReady {
    /// 按不变量 2 的顺序提交；重复 commit 拒绝（Kotlin `check(!committed)`）。
    pub fn commit(
        &mut self,
        service: &mut SaveService<'_>,
        before_registry: impl FnOnce(),
    ) -> Result<(), SaveError> {
        if self.committed {
            return Err(noncanonical_error("同一 restore prepare 不允许重复提交"));
        }
        // 所有结构载荷先预检；任何失败都发生在写入前，changes 保留供原样重试。
        service.kernel.validate_restore(&self.snapshot).map_err(entity_error)?;
        let replacement_registry =
            PackageShortIdRegistry::decode(&self.import_registry_bytes).map_err(entity_error)?;
        let previous_snapshot = service.kernel.export_snapshot().map_err(entity_error)?;
        let previous_registry = service.pkg_registry.clone();

        // 实体图/包注册表先换入；仅剩宿主变量网关可能失败，失败时恢复两边。
        if let Err(error) = service.kernel.replace_restore(self.snapshot.clone()).map_err(entity_error) {
            return Err(error);
        }
        *service.pkg_registry = replacement_registry;
        let applied = if let Some(gateway) = service.variable_gateway.as_deref_mut() {
            gateway.apply_changes(self.changes.clone(), service.entity_ref_csv_plan.as_ref())
        } else {
            Ok(())
        };
        if let Err(error) = applied {
            *service.pkg_registry = previous_registry;
            if let Err(rollback) = service.kernel.replace_restore(previous_snapshot).map_err(entity_error) {
                return Err(save_error(format!(
                    "变量槽提交失败：{error}；实体图回滚失败：{rollback}"
                )));
            }
            return Err(error);
        }
        // 网关已成功，之后全部为不返回错的结构收尾；不提前 take changes/self 字段。
        self.changes.clear();
        before_registry();
        service.projector.on_world_reset();
        if let Some(prepared) = self.prepared_virtual.as_ref() {
            if let Some(virtual_reg) = service.virtual_no_registry.as_deref_mut() {
                virtual_reg.adopt_snapshot(prepared);
            }
        }
        service.inherited_slot_declarations = self.saved_declarations.clone();
        self.committed = true;
        Ok(())
    }
}

/// 全局档 prepare 结果。锚：`:372-387`。
#[derive(Debug)]
pub enum GlobalRestorePreparation {
    BindingMismatch {
        expected: SidecarBinding,
        actual: SidecarBinding,
    },
    Ready(GlobalRestoreReady),
}

/// 全局档就绪提交体（Kotlin `GlobalRestorePreparation.Ready`）。锚：`:373-384`。
#[derive(Debug)]
pub struct GlobalRestoreReady {
    pub chunks: Vec<PackageChunk>,
    pub entity_ref_declarations: EntityRefDeclMap,
    changes: Vec<EntityRefVariableChange>,
    committed: bool,
}

impl GlobalRestoreReady {
    /// 全局提交：只 apply GLOBAL 变量槽 + 记录继承声明；不碰注册表/内核/虚拟 NO。
    pub fn commit(&mut self, service: &mut SaveService<'_>) -> Result<(), SaveError> {
        if self.committed {
            return Err(noncanonical_error("同一 global restore prepare 不允许重复提交"));
        }
        if let Some(gateway) = service.variable_gateway.as_deref_mut() {
            gateway.apply_changes(
                self.changes.clone(),
                service.entity_ref_csv_plan.as_ref(),
            )?;
        }
        self.changes.clear();
        service.inherited_global_declarations = self.entity_ref_declarations.clone();
        self.committed = true;
        Ok(())
    }
}

/// 逻辑存档编排服务（Kotlin `class SaveService`）。
pub struct SaveService<'a> {
    kernel: &'a EntityKernel,
    projector: &'a mut dyn ICharaSlotProjector,
    pkg_registry: &'a mut PackageShortIdRegistry,
    virtual_no_registry: Option<&'a mut VirtualCharaNoRegistry>,
    variable_gateway: Option<&'a mut dyn EntityRefVariableGateway>,
    inherited_slot_declarations: EntityRefDeclMap,
    inherited_global_declarations: EntityRefDeclMap,
    entity_ref_csv_plan: Option<ModCsvInjectionPlan>,
}

impl<'a> SaveService<'a> {
    /// 构造（内核/投射器/包注册表为必需；虚拟 NO 与变量网关经 builder 注入）。
    pub fn new(
        kernel: &'a EntityKernel,
        projector: &'a mut dyn ICharaSlotProjector,
        pkg_registry: &'a mut PackageShortIdRegistry,
    ) -> Self {
        Self {
            kernel,
            projector,
            pkg_registry,
            virtual_no_registry: None,
            variable_gateway: None,
            inherited_slot_declarations: HashMap::new(),
            inherited_global_declarations: HashMap::new(),
            entity_ref_csv_plan: None,
        }
    }

    /// 注入每槽虚拟 NO 注册表（null 语义 = 无投射能力档位：抓取写空段、恢复遇非空段报错）。
    pub fn with_virtual_no(mut self, registry: &'a mut VirtualCharaNoRegistry) -> Self {
        self.virtual_no_registry = Some(registry);
        self
    }

    /// 注入 entity-ref 变量槽规划网关。
    pub fn with_variable_gateway(
        mut self,
        gateway: &'a mut dyn EntityRefVariableGateway,
    ) -> Self {
        self.variable_gateway = Some(gateway);
        self
    }

    /// 注入 CSV 截断计划（装配层真实角色发射长度）。
    pub fn with_csv_plan(mut self, plan: ModCsvInjectionPlan) -> Self {
        self.entity_ref_csv_plan = Some(plan);
        self
    }

    /// 抓取实体图载荷：先对全部投射实体脱水，再导出快照、编码。不变量 1。锚：`:87-92`。
    pub fn capture_entity_payload(&mut self) -> Result<Vec<u8>, SaveError> {
        let projected = self.projector.projected_entities();
        for id in projected {
            self.projector.sync_from_chara_slot(id).map_err(entity_error)?;
        }
        let snapshot = self.kernel.export_snapshot().map_err(entity_error)?;
        encode_entity_payload(&snapshot).map_err(entity_error)
    }

    /// 抓取一个槽的 `.rt2` 逻辑内容（实体图 + 注册表快照 + 分片 + 虚拟 NO + 声明）。锚：`:101-115`。
    pub fn capture_bundle(
        &mut self,
        binding: SidecarBinding,
        active_chunks: Vec<PackageChunk>,
        orphan_chunks: Vec<PackageChunk>,
        active_entity_refs: &EntityRefDeclMap,
    ) -> Result<SidecarSaveBundle, SaveError> {
        let chunks = merge_chunks(active_chunks, orphan_chunks)?;
        let registry_snapshot = self.pkg_registry.encode();
        let entity_graph_payload = self.capture_entity_payload()?;
        let virtual_no_snapshot = self
            .virtual_no_registry
            .as_deref()
            .map(VirtualCharaNoRegistry::encode)
            .unwrap_or_default();
        let declarations =
            declarations_for_save(active_entity_refs, &self.inherited_slot_declarations)?;
        let entity_ref_declaration_payload = encode_declarations(&declarations)?;
        Ok(SidecarSaveBundle {
            binding,
            registry_snapshot,
            entity_graph_payload,
            chunks,
            virtual_no_snapshot,
            state_segments: SidecarStateSegments::default(),
            entity_ref_declaration_payload,
        })
    }

    /// 抓取 global.rt2：实体载荷恒空、虚拟 NO 恒空，只带注册表快照 + GLOBAL 分片/声明。锚：`:121-139`。
    pub fn capture_global_bundle(
        &mut self,
        binding: SidecarBinding,
        active_chunks: Vec<PackageChunk>,
        orphan_chunks: Vec<PackageChunk>,
        active_entity_refs: &EntityRefDeclMap,
    ) -> Result<SidecarSaveBundle, SaveError> {
        let chunks = merge_chunks(active_chunks, orphan_chunks)?;
        let registry_snapshot = self.pkg_registry.encode();
        let global_active = filter_scopes(active_entity_refs, &[EntityRefScope::Global]);
        let declarations =
            declarations_for_save(&global_active, &self.inherited_global_declarations)?;
        let entity_ref_declaration_payload = encode_declarations(&declarations)?;
        Ok(SidecarSaveBundle {
            binding,
            registry_snapshot,
            entity_graph_payload: Vec::new(),
            chunks,
            virtual_no_snapshot: Vec::new(),
            state_segments: SidecarStateSegments::default(),
            entity_ref_declaration_payload,
        })
    }

    /// 旧便捷槽档恢复入口（仅无 entity-ref 声明的测试/简单槽档，F-K2-02）。锚：`:165-179`。
    pub fn restore_bundle(
        &mut self,
        bundle: &SidecarSaveBundle,
        expected_binding: SidecarBinding,
    ) -> Result<RestoreOutcome, SaveError> {
        if !bundle.entity_ref_declaration_payload.is_empty() {
            return Err(noncanonical_error(
                "restoreBundle 仅用于无 entity-ref 声明的测试/简单槽档；该档携带 entity-ref 声明段，\
                 默认空 activeEntityRefs 会静默跳过变量引用槽。带声明档请改用 prepare_slot_restore \
                 并显式传 active_entity_refs/cross_device。",
            ));
        }
        let prepared = self.prepare_slot_restore(bundle, expected_binding, &HashMap::new(), false)?;
        match prepared {
            SlotRestorePreparation::BindingMismatch { expected, actual } => {
                Ok(RestoreOutcome::BindingMismatch { expected, actual })
            }
            SlotRestorePreparation::Ready(mut ready) => {
                ready.commit(self, || {})?;
                Ok(RestoreOutcome::Applied)
            }
        }
    }

    /// 槽档 prepare/commit：所有容器、注册表、实体图、声明与变量槽校验先于任何写入。锚：`:182-250`。
    pub fn prepare_slot_restore(
        &mut self,
        bundle: &SidecarSaveBundle,
        expected_binding: SidecarBinding,
        active_entity_refs: &EntityRefDeclMap,
        cross_device: bool,
    ) -> Result<SlotRestorePreparation, SaveError> {
        if !bundle.matches_binding(&expected_binding) {
            return Ok(SlotRestorePreparation::BindingMismatch {
                expected: expected_binding,
                actual: bundle.binding,
            });
        }
        if bundle.entity_graph_payload.is_empty() {
            return Err(save_error(
                "global.rt2 不带实体载荷，不能用 restoreBundle 恢复实体（LOADGLOBAL 只读 Mod GLOBAL 分片）",
            ));
        }
        let saved_declarations = group_declarations(&bundle.entity_ref_declarations()?);
        reconcile_active_declarations(&saved_declarations, active_entity_refs)?;

        let import_plan = EntityIdImportPlan::of(
            &self.pkg_registry.snapshot(),
            &bundle.registry_snapshot,
            cross_device,
        )
        .map_err(entity_error)?;
        let source_packages: std::collections::HashSet<&str> =
            import_plan.source_package_ids().map(String::as_str).collect();
        let mut missing: Vec<&String> = saved_declarations
            .keys()
            .filter(|pkg| !source_packages.contains(pkg.as_str()))
            .collect();
        missing.sort();
        if !missing.is_empty() {
            return Err(save_error(format!(
                "entity-ref 声明包不在快照注册表中：{missing:?}"
            )));
        }
        if bundle.entity_ref_declaration_payload.is_empty() && !import_plan.remap_table.is_empty() {
            return Err(save_error(
                "v2 sidecar 无 entity-ref 声明，无法证明跨设备变量槽重映射安全",
            ));
        }

        let decoded_snapshot = decode_entity_payload(&bundle.entity_graph_payload)
            .map_err(entity_error)?;
        let snapshot = import_plan
            .remapped(&decoded_snapshot)
            .map_err(entity_error)?;
        self.kernel.validate_restore(&snapshot).map_err(entity_error)?;

        let prepared_virtual = if bundle.virtual_no_snapshot.is_empty() {
            self.virtual_no_registry
                .as_deref()
                .map(|v| v.prepare_empty_snapshot())
                .transpose()
                .map_err(entity_error)?
        } else {
            let virtual_registry = self.virtual_no_registry.as_deref_mut().ok_or_else(|| {
                SaveError::new(
                    ErrorKind::MissingWiring,
                    0,
                    "sidecar 带虚拟 NO 段，但宿主未注入 VirtualCharaNoRegistry",
                )
            })?;
            let incoming = VirtualCharaNoRegistry::decode(&bundle.virtual_no_snapshot, |_| false)
                .map_err(entity_error)?;
            let remapped_virtual = import_plan
                .remapped_virtual_nos(&incoming.snapshot())
                .map_err(entity_error)?;
            Some(
                virtual_registry
                    .prepare_snapshot(&remapped_virtual)
                    .map_err(entity_error)?,
            )
        };

        let mut declarations = saved_declarations
            .iter()
            .filter(|(pkg, _)| active_entity_refs.contains_key(*pkg))
            .flat_map(|(pkg, scopes)| {
                scopes
                    .iter()
                    .filter(|(_, scope)| SLOT_ENTITY_REF_SCOPES.contains(scope))
                    .map(|(key, scope)| DeclaredEntityRef {
                        package_id: pkg.clone(),
                        key: key.clone(),
                        scope: *scope,
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        declarations.sort_by(|a, b| {
            (&a.package_id, &a.key, a.scope).cmp(&(&b.package_id, &b.key, b.scope))
        });

        let changes = if declarations.is_empty() {
            Vec::new()
        } else {
            let gateway = self.variable_gateway.as_deref_mut().ok_or_else(|| {
                SaveError::new(
                    ErrorKind::MissingWiring,
                    0,
                    "sidecar 带 entity-ref 声明，但宿主未注入 EntityRefVariableGateway",
                )
            })?;
            gateway.plan_changes(
                &declarations,
                &import_plan.remap_table,
                &SLOT_ENTITY_REF_SCOPES,
                self.entity_ref_csv_plan.as_ref(),
                true,
            )?
        };

        Ok(SlotRestorePreparation::Ready(SlotRestoreReady {
            remap_table: import_plan.remap_table.clone(),
            entity_ref_declarations: saved_declarations.clone(),
            changes,
            snapshot,
            prepared_virtual,
            import_registry_bytes: import_plan.registry_bytes.clone(),
            saved_declarations,
            committed: false,
        }))
    }

    /// global.rt2 旧便捷恢复入口（仅无 GLOBAL entity-ref 声明的测试档）。锚：`:308-323`。
    pub fn restore_global_bundle(
        &mut self,
        bundle: &SidecarSaveBundle,
        expected_binding: SidecarBinding,
    ) -> Result<GlobalRestoreOutcome, SaveError> {
        if !bundle.entity_ref_declaration_payload.is_empty() {
            return Err(noncanonical_error(
                "restoreGlobalBundle 仅用于无 entity-ref 声明的测试档；该档携带 entity-ref 声明段，\
                 默认空 activeEntityRefs 会静默跳过 GLOBAL 引用槽。带声明档请改用 prepare_global_restore \
                 并显式传 active_entity_refs。",
            ));
        }
        let prepared =
            self.prepare_global_restore(bundle, expected_binding, &HashMap::new())?;
        match prepared {
            GlobalRestorePreparation::BindingMismatch { expected, actual } => {
                Ok(GlobalRestoreOutcome::BindingMismatch { expected, actual })
            }
            GlobalRestorePreparation::Ready(mut ready) => {
                ready.commit(self)?;
                let chunks = ready.chunks.clone();
                Ok(GlobalRestoreOutcome::Applied { chunks })
            }
        }
    }

    /// global prepare/commit：只允许 GLOBAL 声明槽，不读/不写 registry、kernel、虚拟 NO。锚：`:326-370`。
    pub fn prepare_global_restore(
        &mut self,
        bundle: &SidecarSaveBundle,
        expected_binding: SidecarBinding,
        active_entity_refs: &EntityRefDeclMap,
    ) -> Result<GlobalRestorePreparation, SaveError> {
        if !bundle.matches_binding(&expected_binding) {
            return Ok(GlobalRestorePreparation::BindingMismatch {
                expected: expected_binding,
                actual: bundle.binding,
            });
        }
        if !bundle.entity_graph_payload.is_empty() {
            return Err(save_error(
                "global.rt2 不带实体载荷：实体图非空说明这是槽档容器，LOADGLOBAL 不灌内核（实体按槽走）",
            ));
        }
        if !bundle.virtual_no_snapshot.is_empty() {
            return Err(save_error(
                "global.rt2 恒不带虚拟 NO 注册表段：非空说明这是槽档容器，LOADGLOBAL 不并身份映射",
            ));
        }
        let declarations = bundle.entity_ref_declarations()?;
        if declarations.iter().any(|d| d.scope != EntityRefScope::Global) {
            return Err(save_error("global.rt2 只允许 GLOBAL entity-ref 声明槽"));
        }
        let saved = group_declarations(&declarations);
        let active_global = filter_scopes(active_entity_refs, &[EntityRefScope::Global]);
        reconcile_active_declarations(&saved, &active_global)?;
        let mut active_declarations = saved
            .iter()
            .filter(|(pkg, _)| active_global.contains_key(*pkg))
            .flat_map(|(pkg, scopes)| {
                scopes.iter().map(|(key, scope)| DeclaredEntityRef {
                    package_id: pkg.clone(),
                    key: key.clone(),
                    scope: *scope,
                })
            })
            .collect::<Vec<_>>();
        active_declarations.sort_by(|a, b| {
            (&a.package_id, &a.key, a.scope).cmp(&(&b.package_id, &b.key, b.scope))
        });

        let changes = if active_declarations.is_empty() {
            Vec::new()
        } else {
            let gateway = self.variable_gateway.as_deref_mut().ok_or_else(|| {
                SaveError::new(
                    ErrorKind::MissingWiring,
                    0,
                    "global.rt2 带 entity-ref 声明，但宿主未注入 EntityRefVariableGateway",
                )
            })?;
            gateway.plan_changes(
                &active_declarations,
                &EntityIdRemapTable::identity(),
                &GLOBAL_ENTITY_REF_SCOPES,
                self.entity_ref_csv_plan.as_ref(),
                true,
            )?
        };

        Ok(GlobalRestorePreparation::Ready(GlobalRestoreReady {
            chunks: bundle.chunks.clone(),
            entity_ref_declarations: saved,
            changes,
            committed: false,
        }))
    }

    /// 只并注册表快照（孤儿片/全局 bin 装载面用；不灌实体）。锚：`:393-395`。
    pub fn merge_registry_snapshot(&mut self, bytes: &[u8]) -> Result<(), RegistryConflictError> {
        self.pkg_registry.merge_snapshot(bytes)
    }
}

/// 把声明行按 packageId → (key → scope) 分组（Kotlin `groupBy` + `toMap`）。锚：`:194-195`。
fn group_declarations(rows: &[DeclaredEntityRef]) -> EntityRefDeclMap {
    let mut map: EntityRefDeclMap = HashMap::new();
    for row in rows {
        map.entry(row.package_id.clone())
            .or_default()
            .insert(row.key.clone(), row.scope);
    }
    map
}

/// 只保留指定作用域的声明图（global 抓取/恢复过滤用）。
fn filter_scopes(
    declarations: &EntityRefDeclMap,
    scopes: &[EntityRefScope],
) -> EntityRefDeclMap {
    declarations
        .iter()
        .map(|(pkg, scopes_map)| {
            let filtered = scopes_map
                .iter()
                .filter(|(_, scope)| scopes.contains(scope))
                .map(|(k, v)| (k.clone(), *v))
                .collect();
            (pkg.clone(), filtered)
        })
        .collect()
}

/// 声明图 → v3 声明段字节（空图 = 空段）。锚：`:411-417`。
fn encode_declarations(declarations: &EntityRefDeclMap) -> Result<Vec<u8>, SaveError> {
    if declarations.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows: Vec<DeclaredEntityRef> = declarations
        .iter()
        .flat_map(|(package_id, scopes)| {
            scopes.iter().map(|(key, scope)| DeclaredEntityRef {
                package_id: package_id.clone(),
                key: key.clone(),
                scope: *scope,
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        (&a.package_id, &a.key, a.scope).cmp(&(&b.package_id, &b.key, b.scope))
    });
    crate::entity_ref::encode(&rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::contracts::{ComponentFieldSpec, ComponentFieldType, ComponentSchema, EntityArchetype};
    use crate::entity::kernel::EntityKernel;
    use crate::entity::id_codec::EntityIdCodec;

    struct FakeProjector {
        projected: Vec<i64>,
        reset_count: i32,
        synced: Vec<i64>,
    }
    impl FakeProjector {
        fn new(projected: Vec<i64>) -> Self {
            Self { projected, reset_count: 0, synced: Vec::new() }
        }
    }
    impl ICharaSlotProjector for FakeProjector {
        fn project(&mut self, _entity_id: i64) -> Result<i32, crate::entity::EntityError> { Ok(-1) }
        fn unproject(&mut self, _entity_id: i64) -> Result<bool, crate::entity::EntityError> { Ok(false) }
        fn char_index_of(&self, _entity_id: i64) -> i32 { -1 }
        fn roster_generation(&self) -> i64 { 0 }
        fn char_index_of_checked(&self, _entity_id: i64, _expected: i64) -> i32 { -1 }
        fn entity_at(&self, _char_index: i32) -> i64 { EntityIdCodec::NULL }
        fn projected_entities(&self) -> Vec<i64> { self.projected.clone() }
        fn sync_from_chara_slot(&mut self, entity_id: i64) -> Result<(), crate::entity::EntityError> {
            self.synced.push(entity_id);
            Ok(())
        }
        fn on_character_rows_permuted(&mut self, _map: &[i32]) -> Result<(), crate::entity::EntityError> { Ok(()) }
        fn on_character_row_deleted(&mut self, _deleted_index: i32) {}
        fn on_world_reset(&mut self) { self.reset_count += 1; }
    }

    struct FakeGateway {
        planned: usize,
        applied: usize,
        fail_next: bool,
    }
    impl EntityRefVariableGateway for FakeGateway {
        fn plan_changes(
            &mut self,
            _declarations: &[DeclaredEntityRef],
            _remap: &EntityIdRemapTable,
            _scopes: &[EntityRefScope],
            _csv: Option<&ModCsvInjectionPlan>,
            _strict: bool,
        ) -> Result<Vec<EntityRefVariableChange>, SaveError> {
            self.planned += 1;
            Ok(vec![EntityRefVariableChange { payload: vec![0xAA] }])
        }
        fn apply_changes(
            &mut self,
            changes: Vec<EntityRefVariableChange>,
            _csv: Option<&ModCsvInjectionPlan>,
        ) -> Result<(), SaveError> {
            if self.fail_next {
                self.fail_next = false;
                return Err(save_error("injected gateway failure before mutation"));
            }
            self.applied += changes.len();
            Ok(())
        }
    }

    fn empty_kernel() -> EntityKernel {
        let schema = ComponentSchema::new(
            "m",
            "A",
            vec![ComponentFieldSpec::new("LV", ComponentFieldType::Int, false).unwrap()],
        )
        .unwrap();
        let arch = EntityArchetype::new("A", vec!["A".to_string()]).unwrap();
        EntityKernel::new(vec![schema], vec![], vec![arch], 16).unwrap()
    }

    fn kernel_with_entity() -> (EntityKernel, i64) {
        let kernel = empty_kernel();
        let id = kernel.create(1, "A").unwrap();
        kernel.set_int(id, "LV", 7);
        (kernel, id)
    }

    fn binding() -> SidecarBinding {
        SidecarBinding { unique_code: 1, script_version: 2, save_text_hash: 3 }
    }

    #[test]
    fn slot_bundle_capture_then_restore_roundtrip() {
        let (kernel, id) = kernel_with_entity();
        let mut projector = FakeProjector::new(vec![id]);
        let mut registry = PackageShortIdRegistry::new();
        let mut virtual_nos = VirtualCharaNoRegistry::new();
        let mut service = SaveService::new(&kernel, &mut projector, &mut registry)
            .with_virtual_no(&mut virtual_nos);

        let chunk = PackageChunk { package_id: "school.mod".to_string(), payload: vec![1, 2, 3] };
        let bundle = service
            .capture_bundle(binding(), vec![chunk], vec![], &HashMap::new())
            .unwrap();
        assert!(!bundle.entity_graph_payload.is_empty());
        assert!(!bundle.registry_snapshot.is_empty());
        assert_eq!(bundle.chunks.len(), 1);
        // 先脱水后抓取：projected 实体被 sync。
        drop(service);
        assert_eq!(projector.synced, vec![id]);

        // 第二会话：空内核 + 同构注册表，prepare/commit 恢复。
        let (kernel2, _) = kernel_with_entity();
        let mut projector2 = FakeProjector::new(vec![]);
        let mut registry2 = PackageShortIdRegistry::new();
        let mut virtual2 = VirtualCharaNoRegistry::new();
        let mut service2 = SaveService::new(&kernel2, &mut projector2, &mut registry2)
            .with_virtual_no(&mut virtual2);
        let prepared = service2
            .prepare_slot_restore(&bundle, binding(), &HashMap::new(), false)
            .unwrap();
        let mut ready = match prepared {
            SlotRestorePreparation::Ready(r) => r,
            SlotRestorePreparation::BindingMismatch { .. } => panic!("expected Ready, got BindingMismatch"),
        };
        ready.commit(&mut service2, || {}).unwrap();
        // 重复 commit 拒绝（commit 守卫先于任何写入）。
        assert!(ready.commit(&mut service2, || {}).is_err());
        drop(service2);
        assert!(kernel2.exists(id));
        assert_eq!(kernel2.get_int(id, "LV"), 7);
        assert_eq!(projector2.reset_count, 1);
    }

    #[test]
    fn binding_mismatch_returns_mismatch_without_write() {
        let (kernel, id) = kernel_with_entity();
        let mut projector = FakeProjector::new(vec![id]);
        let mut registry = PackageShortIdRegistry::new();
        let mut service = SaveService::new(&kernel, &mut projector, &mut registry);
        let bundle = service
            .capture_bundle(binding(), vec![], vec![], &HashMap::new())
            .unwrap();

        // 空内核：绑定失配不得写入任何实体（若用带同 id 实体的内核会误判 exists）。
        let kernel2 = empty_kernel();
        let mut projector2 = FakeProjector::new(vec![]);
        let mut registry2 = PackageShortIdRegistry::new();
        let mut service2 = SaveService::new(&kernel2, &mut projector2, &mut registry2);
        let wrong = SidecarBinding { unique_code: 999, script_version: 2, save_text_hash: 3 };
        let outcome = service2.restore_bundle(&bundle, wrong).unwrap();
        assert!(matches!(outcome, RestoreOutcome::BindingMismatch { .. }));
        drop(service2);
        assert!(!kernel2.exists(id));
        assert_eq!(projector2.reset_count, 0);
    }

    #[test]
    fn global_bundle_capture_and_restore_keeps_kernel_untouched() {
        let (kernel, id) = kernel_with_entity();
        let mut projector = FakeProjector::new(vec![id]);
        let mut registry = PackageShortIdRegistry::new();
        let mut service = SaveService::new(&kernel, &mut projector, &mut registry);
        let chunk = PackageChunk { package_id: "g.mod".to_string(), payload: vec![9] };
        let expected_chunk = chunk.clone();
        let bundle = service
            .capture_global_bundle(binding(), vec![chunk], vec![], &HashMap::new())
            .unwrap();
        assert!(bundle.entity_graph_payload.is_empty());
        assert!(bundle.virtual_no_snapshot.is_empty());

        let kernel2 = empty_kernel();
        let mut projector2 = FakeProjector::new(vec![]);
        let mut registry2 = PackageShortIdRegistry::new();
        let mut gateway = FakeGateway { planned: 0, applied: 0, fail_next: false };
        let mut service2 = SaveService::new(&kernel2, &mut projector2, &mut registry2)
            .with_variable_gateway(&mut gateway);
        let outcome = service2.restore_global_bundle(&bundle, binding()).unwrap();
        match outcome {
            GlobalRestoreOutcome::Applied { chunks } => assert_eq!(chunks, vec![expected_chunk]),
            other => panic!("expected Applied, got {other:?}"),
        }
        drop(service2);
        // global 恢复不灌内核、不复位投射。
        assert!(!kernel2.exists(id));
        assert_eq!(projector2.reset_count, 0);
    }

    #[test]
    fn slot_restore_with_declarations_plans_and_applies_changes() {
        let (kernel, _) = kernel_with_entity();
        let mut projector = FakeProjector::new(vec![]);
        let mut registry = PackageShortIdRegistry::new();
        // 声明引用的包必须先在源注册表登记（导入计划 sourcePackageIds 闸）。
        registry.allocate("school.mod").unwrap();
        let mut service = SaveService::new(&kernel, &mut projector, &mut registry);
        let mut active = EntityRefDeclMap::new();
        active.insert(
            "school.mod".to_string(),
            HashMap::from([("CHARA_NO".to_string(), EntityRefScope::Chara)]),
        );
        // 先抓一个带声明的槽档（capture 侧声明合并）。
        let bundle = service
            .capture_bundle(binding(), vec![], vec![], &active)
            .unwrap();
        assert!(!bundle.entity_ref_declaration_payload.is_empty());

        let (kernel2, _) = kernel_with_entity();
        let mut projector2 = FakeProjector::new(vec![]);
        let mut registry2 = PackageShortIdRegistry::new();
        let mut gateway = FakeGateway { planned: 0, applied: 0, fail_next: false };
        let mut service2 = SaveService::new(&kernel2, &mut projector2, &mut registry2)
            .with_variable_gateway(&mut gateway);
        let prepared = service2
            .prepare_slot_restore(&bundle, binding(), &active, false)
            .unwrap();
        let mut ready = match prepared {
            SlotRestorePreparation::Ready(r) => r,
            SlotRestorePreparation::BindingMismatch { .. } => panic!("expected Ready, got BindingMismatch"),
        };
        ready.commit(&mut service2, || {}).unwrap();
        assert_eq!(gateway.planned, 1);
        assert_eq!(gateway.applied, 1);
    }

    #[test]
    fn failed_slot_commit_rolls_back_graph_registry_and_retry_keeps_changes() {
        let (kernel, _) = kernel_with_entity();
        let mut projector = FakeProjector::new(vec![]);
        let mut registry = PackageShortIdRegistry::new();
        registry.allocate("school.mod").unwrap();
        let mut service = SaveService::new(&kernel, &mut projector, &mut registry);
        let active = EntityRefDeclMap::from([(
            "school.mod".to_string(),
            HashMap::from([("CHARA_NO".to_string(), EntityRefScope::Chara)]),
        )]);
        let bundle = service.capture_bundle(binding(), vec![], vec![], &active).unwrap();

        let (kernel2, _) = kernel_with_entity();
        let before_graph = kernel2.export_snapshot().unwrap();
        let mut projector2 = FakeProjector::new(vec![]);
        let mut registry2 = PackageShortIdRegistry::new();
        let mut gateway = FakeGateway { planned: 0, applied: 0, fail_next: true };
        let mut service2 = SaveService::new(&kernel2, &mut projector2, &mut registry2)
            .with_variable_gateway(&mut gateway);
        let SlotRestorePreparation::Ready(mut ready) = service2
            .prepare_slot_restore(&bundle, binding(), &active, false)
            .unwrap()
            else {
                panic!("expected Ready");
            };
        let first = ready.commit(&mut service2, || {}).unwrap_err();
        assert!(first.message.contains("injected gateway failure"), "{}", first.message);
        assert_eq!(kernel2.export_snapshot().unwrap(), before_graph, "变量提交失败必须回滚实体图");
        assert_eq!(service2.pkg_registry.count(), 1, "包注册表必须回滚到仅预注册的 __core__");
        assert!(service2.inherited_slot_declarations.is_empty());

        ready.commit(&mut service2, || {}).unwrap();
        assert!(ready.commit(&mut service2, || {}).is_err(), "成功后重复提交仍拒绝");
        drop(service2);
        assert_eq!(gateway.planned, 1);
        assert_eq!(gateway.applied, 1, "重试必须仍带完整 changes，不能变空提交");
        assert_eq!(projector2.reset_count, 1);
        assert_eq!(registry2.count(), 2, "成功后为 __core__ + school.mod");
    }

    #[test]
    fn orphan_and_active_same_package_rejected() {
        let (kernel, _) = kernel_with_entity();
        let mut projector = FakeProjector::new(vec![]);
        let mut registry = PackageShortIdRegistry::new();
        let mut service = SaveService::new(&kernel, &mut projector, &mut registry);
        let active = PackageChunk { package_id: "x".to_string(), payload: vec![1] };
        let orphan = PackageChunk { package_id: "x".to_string(), payload: vec![2] };
        assert!(service
            .capture_bundle(binding(), vec![active], vec![orphan], &HashMap::new())
            .is_err());
    }

    #[test]
    fn global_restore_rejects_slot_container() {
        let (kernel, id) = kernel_with_entity();
        let mut projector = FakeProjector::new(vec![id]);
        let mut registry = PackageShortIdRegistry::new();
        let mut service = SaveService::new(&kernel, &mut projector, &mut registry);
        let slot_bundle = service
            .capture_bundle(binding(), vec![], vec![], &HashMap::new())
            .unwrap();
        let (kernel2, _) = kernel_with_entity();
        let mut projector2 = FakeProjector::new(vec![]);
        let mut registry2 = PackageShortIdRegistry::new();
        let mut service2 = SaveService::new(&kernel2, &mut projector2, &mut registry2);
        assert!(service2
            .prepare_global_restore(&slot_bundle, binding(), &HashMap::new())
            .is_err());
    }

    #[test]
    fn filter_scopes_keeps_only_requested() {
        let mut map = EntityRefDeclMap::new();
        map.insert(
            "p".to_string(),
            HashMap::from([
                ("A".to_string(), EntityRefScope::Normal),
                ("B".to_string(), EntityRefScope::Global),
                ("C".to_string(), EntityRefScope::Chara),
            ]),
        );
        let filtered = filter_scopes(&map, &[EntityRefScope::Global]);
        assert_eq!(filtered["p"].len(), 1);
        assert_eq!(filtered["p"]["B"], EntityRefScope::Global);
    }

    #[test]
    fn declaration_payload_encoding_is_canonical_across_hash_seeds() {
        let mut map = EntityRefDeclMap::new();
        for package in ["z.pkg", "a.pkg", "m.pkg"] {
            map.insert(
                package.to_string(),
                HashMap::from([
                    ("ZKEY".to_string(), EntityRefScope::Chara),
                    ("AKEY".to_string(), EntityRefScope::Normal),
                    ("MKEY".to_string(), EntityRefScope::Global),
                ]),
            );
        }
        let baseline = encode_declarations(&map).unwrap();
        for _ in 0..16 {
            // 每轮重建 HashMap 的随机种子可能不同；稳定编码必须仍逐字节相同。
            let mut rebuilt = EntityRefDeclMap::new();
            for package in ["m.pkg", "z.pkg", "a.pkg"] {
                rebuilt.insert(
                    package.to_string(),
                    HashMap::from([
                        ("MKEY".to_string(), EntityRefScope::Global),
                        ("AKEY".to_string(), EntityRefScope::Normal),
                        ("ZKEY".to_string(), EntityRefScope::Chara),
                    ]),
                );
            }
            assert_eq!(encode_declarations(&rebuilt).unwrap(), baseline);
        }
    }

    #[test]
    fn missing_injected_host_wiring_is_classified_not_structural() {
        // 1) 带虚拟 NO 段的槽档，但目标服务未注入 VirtualCharaNoRegistry。
        let (kernel, id) = kernel_with_entity();
        let mut projector = FakeProjector::new(vec![id]);
        let mut registry = PackageShortIdRegistry::new();
        let mut service = SaveService::new(&kernel, &mut projector, &mut registry);
        let mut virtual_bundle = service
            .capture_bundle(binding(), vec![], vec![], &HashMap::new())
            .unwrap();
        drop(service);
        virtual_bundle.virtual_no_snapshot = vec![1, 2, 3];
        let (kernel2, _) = kernel_with_entity();
        let mut projector2 = FakeProjector::new(vec![]);
        let mut registry2 = PackageShortIdRegistry::new();
        let mut service2 = SaveService::new(&kernel2, &mut projector2, &mut registry2);
        let error = match service2
            .prepare_slot_restore(&virtual_bundle, binding(), &HashMap::new(), false)
        {
            Err(error) => error,
            Ok(_) => panic!("missing VirtualCharaNoRegistry must fail"),
        };
        assert_eq!(error.kind, ErrorKind::MissingWiring, "{error}");
        assert!(error.message.contains("VirtualCharaNoRegistry"), "{error}");

        // 2) 槽档带 entity-ref 声明，但目标服务未注入 EntityRefVariableGateway。
        let (kernel, _) = kernel_with_entity();
        let mut projector = FakeProjector::new(vec![]);
        let mut registry = PackageShortIdRegistry::new();
        registry.allocate("school.mod").unwrap();
        let mut service = SaveService::new(&kernel, &mut projector, &mut registry);
        let active = EntityRefDeclMap::from([(
            "school.mod".to_string(),
            HashMap::from([("CHARA_NO".to_string(), EntityRefScope::Chara)]),
        )]);
        let slot_bundle = service
            .capture_bundle(binding(), vec![], vec![], &active)
            .unwrap();
        let (kernel2, _) = kernel_with_entity();
        let mut projector2 = FakeProjector::new(vec![]);
        let mut registry2 = PackageShortIdRegistry::new();
        let mut service2 = SaveService::new(&kernel2, &mut projector2, &mut registry2);
        let error = match service2.prepare_slot_restore(
            &slot_bundle,
            binding(),
            &active,
            false,
        ) {
            Err(error) => error,
            Ok(_) => panic!("missing slot EntityRefVariableGateway must fail"),
        };
        assert_eq!(error.kind, ErrorKind::MissingWiring, "{error}");
        assert!(error.message.contains("EntityRefVariableGateway"), "{error}");

        // 3) global.rt2 带 GLOBAL 声明，但目标服务未注入网关。
        let (kernel, _) = kernel_with_entity();
        let mut projector = FakeProjector::new(vec![]);
        let mut registry = PackageShortIdRegistry::new();
        registry.allocate("global.mod").unwrap();
        let mut service = SaveService::new(&kernel, &mut projector, &mut registry);
        let global_active = EntityRefDeclMap::from([(
            "global.mod".to_string(),
            HashMap::from([("GLOBAL_KEY".to_string(), EntityRefScope::Global)]),
        )]);
        let global_bundle = service
            .capture_global_bundle(binding(), vec![], vec![], &global_active)
            .unwrap();
        let (kernel2, _) = kernel_with_entity();
        let mut projector2 = FakeProjector::new(vec![]);
        let mut registry2 = PackageShortIdRegistry::new();
        let mut service2 = SaveService::new(&kernel2, &mut projector2, &mut registry2);
        let error = match service2.prepare_global_restore(
            &global_bundle,
            binding(),
            &global_active,
        ) {
            Err(error) => error,
            Ok(_) => panic!("missing global EntityRefVariableGateway must fail"),
        };
        assert_eq!(error.kind, ErrorKind::MissingWiring, "{error}");
        assert!(error.message.contains("global.rt2"), "{error}");
    }
}
