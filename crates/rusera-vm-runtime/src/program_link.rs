//! runtime 主链接线（W28-L3 第五轮，任务 1）。
//!
//! 把解码后的 base/模块 [`Program`] 经 `rusera-vm-patch` 的 ir_bridge 投影成链接器 DTO，
//! 端到端走 [`ProgramModuleLinker::link_with_order`]（事件分类 + 外部导入注入 + 字级重写），
//! 再由 [`LinkedProgramImage::into_program`] 写回 ir `Program`。
//!
//! 两条入口：
//! - [`link_programs`]：调用方手构 [`EventClassifier`]（可用 [`HashSetEventClassifier::era_tw`]
//!   的 Kotlin 权威 11 名）与每模块导入表（[`ImportTableView`]，如 `PackageImports`/[`VecImportTable`]）。
//! - [`link_manifest_programs`]：生产装配，直接吃内存 manifest 字节（[`ManifestSource`]），
//!   经 [`ManifestCodec`] 解码出 [`ModuleDescriptor`]，内部构造事件分类器与清单导入表后走同一主链。
//!
//! 语义锚：`core/patch/ModuleLinker.kt:104-260`（link 主流程）、
//! `core/frontend/Symbols.kt:80-100`（事件名单/isEventLabelName）、
//! `external_import_table.rs`（PackageImports/ImportTableView）。

use rusera_vm_ir::program::Program;
use rusera_vm_ir::symbol_catalog::ResolverPolicy;
use rusera_vm_patch::instruction_rewriter::{ImportTableEntry, VecImportTable};
use rusera_vm_patch::ir_bridge::{EventClassifier, HashSetEventClassifier};
use rusera_vm_patch::link_order::LinkOrder;
use rusera_vm_patch::manifest_codec::ManifestCodec;
use rusera_vm_patch::manifest_loader::ManifestSource;
use rusera_vm_patch::model::ModuleDescriptor;
use rusera_vm_patch::program_module_linker::{
    BaseProgramInput, LinkedProgramImage, ProgramLinkError, ProgramModuleInput, ProgramModuleLinker,
};
use rusera_vm_patch::call_relocation::ImportTableView;

use crate::AdaptedImage;

/// 一个待链接模块的 runtime 源（packageId + 解码 Program + 可选外部导入表）。
pub struct ModuleLinkSource<'a> {
    pub package_id: String,
    pub program: &'a Program<'a>,
    pub imports: Option<&'a dyn ImportTableView>,
}

/// Structured failure of the runtime program-linking chain. Each variant keeps
/// the failing phase and its source error instead of flattening everything to text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    ProgramLink(ProgramLinkError),
    IntoProgram(ProgramLinkError),
    Adapt(crate::AdapterError),
    BaseDecode(String),
    ModuleDecode { module: String, message: String },
    ManifestDecode { module: String, message: String },
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProgramLink(error) | Self::IntoProgram(error) => write!(f, "{error}"),
            Self::Adapt(error) => write!(f, "链接 Program 降级为 AdaptedImage 失败: {error}"),
            Self::BaseDecode(error) => write!(f, "base erbc 容器解码失败: {error}"),
            Self::ModuleDecode { module, message } => {
                write!(f, "模块 {module} erbc 容器解码失败: {message}")
            }
            Self::ManifestDecode { module, message } => {
                write!(f, "manifest {module} 解码失败: {message}")
            }
        }
    }
}

impl std::error::Error for LinkError {}

impl LinkError {
    /// Stable discriminant for callers that dispatch without matching display text.
    pub fn phase(&self) -> &'static str {
        match self {
            Self::ProgramLink(_) => "program-link",
            Self::IntoProgram(_) => "into-program",
            Self::Adapt(_) => "adapt",
            Self::BaseDecode(_) => "base-decode",
            Self::ModuleDecode { .. } => "module-decode",
            Self::ManifestDecode { .. } => "manifest-decode",
        }
    }
}

/// 端到端链接 base + 模块 Program，返回链接镜像（调用方再 [`LinkedProgramImage::into_program`]）。
///
/// `events` 为 None 时事件候选不标注（纯 DTO 直连测试）；生产路径传
/// [`HashSetEventClassifier::era_tw`] 或 manifest EventRegistry 适配。
pub fn link_programs(
    base: &Program<'_>,
    modules: &[ModuleLinkSource<'_>],
    policy: ResolverPolicy,
    order: Option<&LinkOrder>,
    events: Option<&dyn EventClassifier>,
) -> Result<LinkedProgramImage, String> {
    link_programs_typed(base, modules, policy, order, events).map_err(|error| error.to_string())
}

/// Typed core of [`link_programs`].
pub fn link_programs_typed(
    base: &Program<'_>,
    modules: &[ModuleLinkSource<'_>],
    policy: ResolverPolicy,
    order: Option<&LinkOrder>,
    events: Option<&dyn EventClassifier>,
) -> Result<LinkedProgramImage, LinkError> {
    let base_input = BaseProgramInput::from_ir_program(base);
    let mut inputs = Vec::with_capacity(modules.len());
    for m in modules {
        inputs.push(ProgramModuleInput::from_ir_program_with(
            m.package_id.clone(),
            m.program,
            Vec::new(),
            Default::default(),
            events,
            m.imports,
        ));
    }
    ProgramModuleLinker::link_with_order(base_input, inputs, policy, order)
        .map_err(LinkError::ProgramLink)
}

/// 纯内存链接（[`link_programs`]，无 manifest 字节）→ 直接降级为 [`AdaptedImage`]。
///
/// 与 [`link_manifest_containers_to_adapted`] 对称：供调用方手构 [`ModuleLinkSource`]
/// （如 session 内存 e2e）时省去 `into_program → Program::encode → AdaptedImage::from_bytes`
/// 的往返；最终统一汇聚到 [`AdaptedImage::from_program`]。磁盘 erbc 主路径仍走
/// [`AdaptedImage::from_image`] / [`AdaptedImage::open`]。
pub fn link_programs_to_adapted(
    base: &Program<'_>,
    modules: &[ModuleLinkSource<'_>],
    policy: ResolverPolicy,
    order: Option<&LinkOrder>,
    events: Option<&dyn EventClassifier>,
) -> Result<AdaptedImage, String> {
    link_programs_to_adapted_typed(base, modules, policy, order, events)
        .map_err(|error| error.to_string())
}

/// Typed core of [`link_programs_to_adapted`].
pub fn link_programs_to_adapted_typed(
    base: &Program<'_>,
    modules: &[ModuleLinkSource<'_>],
    policy: ResolverPolicy,
    order: Option<&LinkOrder>,
    events: Option<&dyn EventClassifier>,
) -> Result<AdaptedImage, LinkError> {
    let image = link_programs_typed(base, modules, policy, order, events)?;
    let program = image.into_program(0).map_err(LinkError::IntoProgram)?;
    AdaptedImage::from_program(program).map_err(LinkError::Adapt)
}

/// 一个带 ERBM manifest 的待链接模块（manifest 字节 + 解码后的零基线 Program）。
pub struct ManifestModuleSource<'a> {
    pub manifest: ManifestSource,
    pub program: &'a Program<'a>,
}

/// 字节级模块源：ERBM manifest 字节 + erbc 程序容器字节（零基线模块或补丁覆盖体）。
pub struct ManifestContainerSource<'a> {
    pub manifest: ManifestSource,
    /// erbc 容器原始字节（`Program::decode` / `decode_patch_overlay` 输入）。
    pub erbc: &'a [u8],
    /// `true` = 补丁覆盖体（函数入口/调用点 pc 相对 base 绝对化），走
    /// [`Program::decode_patch_overlay`]；`false`（默认）= 零基线模块，走 [`Program::decode`]。
    pub patch_overlay: bool,
}

/// 生产统一装载入口（W28-R2-L3 r9 任务②，Inventory 高优先缺口 #6）：
/// erbc 容器字节 → [`Program::decode`]（补丁模块走 [`Program::decode_patch_overlay`]）
/// → [`link_manifest_programs`]（manifest 解码 + 事件/导入装配 + `link_with_order`）
/// → [`LinkedProgramImage::into_program`]。
///
/// 对齐 Kotlin 装载链 `core/loader/ProgramLoader.kt`（base erbc + 模块 manifest/erbc
/// 装载→链接→Program）与 `core/loader/ModPatchLoader.kt`（manifest 声明事务）。调用方不再
/// 自行解码容器；fail-closed：base 或任一模块容器解码失败即整体拒绝，不产出半成品。
/// manifest 解码/事件分类/两阶段外部导入物理绑定语义与 [`link_manifest_programs`] 完全一致。
#[cfg(test)]
pub fn link_manifest_containers(
    base_erbc: &[u8],
    modules: &[ManifestContainerSource<'_>],
    policy: ResolverPolicy,
    order: Option<&LinkOrder>,
    extra_event_keys: &[String],
) -> Result<ManifestLinkResult, String> {
    link_manifest_containers_typed(base_erbc, modules, policy, order, extra_event_keys)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
fn link_manifest_containers_typed(
    base_erbc: &[u8],
    modules: &[ManifestContainerSource<'_>],
    policy: ResolverPolicy,
    order: Option<&LinkOrder>,
    extra_event_keys: &[String],
) -> Result<ManifestLinkResult, LinkError> {
    let base = rusera_vm_ir::program::decode(base_erbc).map_err(LinkError::BaseDecode)?;

    // 模块容器解码（借用各自 erbc 字节，生命周期覆盖本次链接调用）。
    let mut decoded: Vec<Program<'_>> = Vec::with_capacity(modules.len());
    for m in modules {
        let program = if m.patch_overlay {
            rusera_vm_ir::program::decode_patch_overlay(m.erbc)
        } else {
            rusera_vm_ir::program::decode(m.erbc)
        }
        .map_err(|message| LinkError::ModuleDecode {
            module: m.manifest.name.clone(),
            message,
        })?;
        decoded.push(program);
    }

    let sources: Vec<ManifestModuleSource<'_>> = modules
        .iter()
        .zip(decoded.iter())
        .map(|(m, program)| ManifestModuleSource {
            manifest: m.manifest.clone(),
            program,
        })
        .collect();

    link_manifest_programs_typed(&base, &sources, policy, order, extra_event_keys)
}

/// manifest 生产装配结果：链接镜像 + 写回的 ir Program + 解码出的描述符（链接序）。
#[derive(Debug)]
pub struct ManifestLinkResult {
    pub image: LinkedProgramImage,
    pub program: Program<'static>,
    pub descriptors: Vec<ModuleDescriptor>,
}

/// 生产入口：manifest 字节 → 解码 [`ModuleDescriptor`] → 事件分类器 + 清单导入表/描述符注入
/// → [`ProgramModuleLinker::link_with_order`] → [`LinkedProgramImage::into_program`]。
///
/// 与 [`link_programs`] 的区别：调用方不再手构 `VecImportTable`/`EventClassifier`/descriptor，
/// 本函数从 manifest 真实字节装配（[`ManifestCodec::decode`]，与 `ManifestLoader` 同一解码层）。
///
/// manifest `externalCalls` 仅提供哨兵槽位名（占位条目）；最终物理绑定由
/// [`ProgramModuleLinker::link_with_order`] 在 catalog 建成后经 `resolve_external_imports`
/// 两阶段完成：sibling 提供者解析为 `resolved=true/physical_index`，缺名/事件名走缺名残桩（S9）。
/// 本函数签名保持不变。
///
/// `extra_event_keys` 追加 manifest/EventRegistry 声明的额外事件键（大写归一）；权威 11 名由
/// [`HashSetEventClassifier::era_tw`] 内置（`core/frontend/Symbols.kt:80-84`）。
pub fn link_manifest_programs(
    base: &Program<'_>,
    modules: &[ManifestModuleSource<'_>],
    policy: ResolverPolicy,
    order: Option<&LinkOrder>,
    extra_event_keys: &[String],
) -> Result<ManifestLinkResult, String> {
    link_manifest_programs_typed(base, modules, policy, order, extra_event_keys)
        .map_err(|error| error.to_string())
}

/// Typed core of [`link_manifest_programs`].
pub fn link_manifest_programs_typed(
    base: &Program<'_>,
    modules: &[ManifestModuleSource<'_>],
    policy: ResolverPolicy,
    order: Option<&LinkOrder>,
    extra_event_keys: &[String],
) -> Result<ManifestLinkResult, LinkError> {
    // 1. 解码全部 manifest（fail-closed：任一坏档整体拒绝，不产出半成品）。
    let mut descriptors: Vec<ModuleDescriptor> = Vec::with_capacity(modules.len());
    for m in modules {
        let desc = ManifestCodec::decode(&m.manifest.bytes).map_err(|message| {
            LinkError::ManifestDecode {
                module: m.manifest.name.clone(),
                message: message.to_string(),
            }
        })?;
        descriptors.push(desc);
    }

    // 2. 事件分类器：Kotlin 权威 11 名 + 调用方追加的 manifest 事件键。
    let mut events = HashSetEventClassifier::era_tw();
    for key in extra_event_keys {
        events
            .event_keys
            .insert(rusera_vm_ir::java_unicode_upper::uppercase_str(key));
    }

    // 3. base + 模块 DTO；每模块注入 manifest 描述符/导入表/覆盖声明。
    let base_input = BaseProgramInput::from_ir_program(base);
    let mut inputs = Vec::with_capacity(modules.len());
    for (i, m) in modules.iter().enumerate() {
        let desc = &descriptors[i];
        let mut input = ProgramModuleInput::from_ir_program_with(
            desc.package_id.clone(),
            m.program,
            Vec::new(),
            Default::default(),
            Some(&events),
            None,
        );
        // manifest externalCalls → 清单导入槽（未解析；哨兵名供 MissingByName 残桩决议）。
        let entries = desc
            .external_calls
            .iter()
            .enumerate()
            .map(|(idx, name)| ImportTableEntry {
                name: name.clone(),
                import_index: idx as i32,
                physical_index: -1,
                resolved: false,
            })
            .collect();
        input.external_calls = desc.external_calls.clone();
        input.import_table = Some(VecImportTable { entries });
        input.descriptor = Some(desc.clone());
        input.declared_overrides = desc.override_functions.iter().cloned().collect();
        inputs.push(input);
    }

    let image = ProgramModuleLinker::link_with_order(base_input, inputs, policy, order)
        .map_err(LinkError::ProgramLink)?;
    let program = image
        .clone()
        .into_program(0)
        .map_err(LinkError::IntoProgram)?;
    Ok(ManifestLinkResult {
        image,
        program,
        descriptors,
    })
}

/// 内存 / Mod 生产装载统一入口（W28-R2-L3 r13 任务①）：
/// [`link_manifest_containers`] 链接产物直接经 [`AdaptedImage::from_program`] 降级为可执行镜像，
/// 消除调用方 `link → Program::encode → AdaptedImage::from_bytes` 的重复编解码往返。
///
/// 返回 [`LinkedAdaptedImage`]：`adapted` 供 `Session` / `KernelExec` 驱动；`link` / `descriptors`
/// 保留链接镜像与模块描述符，供诊断、外部导入解析与指纹核对。磁盘 erbc 主路径仍走
/// [`AdaptedImage::from_image`] / [`AdaptedImage::open`]（`ProgramImage` 携带 meta/idx/统计）。
#[cfg(test)]
pub fn link_manifest_containers_to_adapted(
    base_erbc: &[u8],
    modules: &[ManifestContainerSource<'_>],
    policy: ResolverPolicy,
    order: Option<&LinkOrder>,
    extra_event_keys: &[String],
) -> Result<LinkedAdaptedImage, String> {
    link_manifest_containers_to_adapted_typed(base_erbc, modules, policy, order, extra_event_keys)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
fn link_manifest_containers_to_adapted_typed(
    base_erbc: &[u8],
    modules: &[ManifestContainerSource<'_>],
    policy: ResolverPolicy,
    order: Option<&LinkOrder>,
    extra_event_keys: &[String],
) -> Result<LinkedAdaptedImage, LinkError> {
    let result =
        link_manifest_containers_typed(base_erbc, modules, policy, order, extra_event_keys)?;
    let ManifestLinkResult {
        image,
        program,
        descriptors,
    } = result;
    let adapted = AdaptedImage::from_program(program).map_err(LinkError::Adapt)?;
    Ok(LinkedAdaptedImage {
        adapted,
        link: image,
        descriptors,
    })
}

/// [`link_manifest_containers_to_adapted`] 产物：可执行镜像 + 链接诊断信息。
#[derive(Debug)]
pub struct LinkedAdaptedImage {
    /// 可直接喂给 `Session::from_image` / `KernelExec::new` 的懒降级镜像。
    pub adapted: AdaptedImage,
    /// 链接器原始镜像（候选 / 重写字 / 残桩等）。
    pub link: LinkedProgramImage,
    /// 按链接序解码出的模块描述符。
    pub descriptors: Vec<ModuleDescriptor>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusera_vm_ir::program::{FuncInfo, Inst};
    use rusera_vm_patch::instruction_rewriter::{ImportTableEntry, VecImportTable};
    use rusera_vm_patch::ir_bridge::HashSetEventClassifier;
    use std::borrow::Cow;

    fn prog(
        code: Vec<Inst>,
        fns: Vec<FuncInfo<'static>>,
        strings: Vec<&str>,
        constants: Vec<i64>,
    ) -> Program<'static> {
        Program {
            version: 1,
            strings: strings
                .into_iter()
                .map(|s| Cow::Owned(s.to_string()))
                .collect(),
            constants,
            exprs: None,
            stmts: None,
            functions: fns,
            entry_function: 0,
            global_slots: 0,
            code: code.into(),
            lines: None,
            call_args: vec![],
        }
    }

    fn fn_info(name: &str, entry_pc: i32) -> FuncInfo<'static> {
        FuncInfo {
            name: Cow::Owned(name.to_string()),
            entry_pc,
            arity: 0,
            slot_count: 1,
            labels: vec![],
            param_names: vec![],
        }
    }

    #[test]
    fn end_to_end_link_with_events_and_imports() {
        let base = prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("BASEF", 0)],
            vec!["S"],
            vec![10],
        );
        // 模块：事件函数 EVENTFIRST；_CALL a=-1（外部哨兵 extIdx=0）→ 未解析 MISSING_X；RET。
        let module = prog(
            vec![Inst::new(22, -1, 0, 0), Inst::new(23, -1, 0, 0)],
            vec![fn_info("EVENTFIRST", 0)],
            vec!["T"],
            vec![20],
        );
        let imports = VecImportTable {
            entries: vec![ImportTableEntry {
                name: "MISSING_X".to_string(),
                import_index: 0,
                physical_index: -1,
                resolved: false,
            }],
        };
        let events = HashSetEventClassifier::era_tw();
        let src = ModuleLinkSource {
            package_id: "mod".to_string(),
            program: &module,
            imports: Some(&imports),
        };

        let img = link_programs(
            &base,
            &[src],
            ResolverPolicy::LegacyLastWins,
            None,
            Some(&events),
        )
        .unwrap();

        // 事件候选被标注（Kotlin isEventLabelName 口径）。
        let ev = img
            .candidates
            .iter()
            .find(|c| c.meta.key == "EVENTFIRST")
            .expect("事件候选存在");
        assert!(ev.meta.is_event);

        // 未解析导入 → 1 个残桩；模块 _CALL.a 改写为残桩函数绝对下标 2。
        assert_eq!(img.stub_count, 1);
        assert_eq!(img.code_words[5], 2);

        // 写回 ir Program：base 1 + 模块 2 + 残桩 3 = 6 条指令；函数 base+模块+残桩=3。
        let out = img.into_program(0).unwrap();
        assert_eq!(out.code.len(), 6);
        assert_eq!(out.functions.len(), 3);
        assert_eq!(
            out.functions[2].name,
            format!("{}MISSING_X", rusera_vm_patch::MISSING_CALL_KEY_PREFIX)
        );
    }

    #[test]
    fn manifest_production_entry_decodes_and_links_in_memory() {
        use rusera_vm_patch::manifest_codec::ManifestCodec;
        use rusera_vm_patch::model::ModuleDescriptor;

        let base = prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("BASEF", 0)],
            vec!["S"],
            vec![10],
        );
        let module = prog(
            vec![Inst::new(22, -1, 0, 0), Inst::new(23, -1, 0, 0)],
            vec![fn_info("EVENTFIRST", 0)],
            vec!["T"],
            vec![20],
        );

        // 内存构造 manifest（不依赖语料）：packageId + 一个未解析外部导入。
        let mut desc = ModuleDescriptor::default();
        desc.package_id = "mod".to_string();
        desc.external_calls = vec!["MISSING_X".to_string()];
        let manifest_bytes = ManifestCodec::encode(&desc);
        let source = ManifestModuleSource {
            manifest: ManifestSource::new("mod.erbm", manifest_bytes),
            program: &module,
        };

        let result =
            link_manifest_programs(&base, &[source], ResolverPolicy::LegacyLastWins, None, &[])
                .unwrap();

        // manifest 解码回描述符。
        assert_eq!(result.descriptors.len(), 1);
        assert_eq!(result.descriptors[0].package_id, "mod");
        assert_eq!(result.descriptors[0].external_calls, vec!["MISSING_X"]);

        // 事件标注 + 未解析导入残桩 + 写回 Program。
        let ev = result
            .image
            .candidates
            .iter()
            .find(|c| c.meta.key == "EVENTFIRST")
            .expect("事件候选存在");
        assert!(ev.meta.is_event);
        assert_eq!(result.image.stub_count, 1);
        assert_eq!(result.program.functions.len(), 3);
        assert_eq!(result.program.code.len(), 6);
        assert_eq!(
            result.program.functions[2].name,
            format!("{}MISSING_X", rusera_vm_patch::MISSING_CALL_KEY_PREFIX)
        );
    }

    #[test]
    fn manifest_link_binds_sibling_import_physically() {
        use rusera_vm_patch::manifest_codec::ManifestCodec;
        use rusera_vm_patch::model::ModuleDescriptor;

        let base = prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("BASEF", 0)],
            vec!["S"],
            vec![10],
        );
        let caller = prog(
            vec![Inst::new(22, -1, 0, 0), Inst::new(23, -1, 0, 0)],
            vec![fn_info("CALLER_A", 0)],
            vec!["A"],
            vec![1],
        );
        let provider = prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("HELPER_B", 0)],
            vec!["B"],
            vec![2],
        );

        let mut da = ModuleDescriptor::default();
        da.package_id = "mod-a".to_string();
        da.external_calls = vec!["HELPER_B".to_string()];
        let mut db = ModuleDescriptor::default();
        db.package_id = "mod-b".to_string();
        let src_a = ManifestModuleSource {
            manifest: ManifestSource::new("a.erbm", ManifestCodec::encode(&da)),
            program: &caller,
        };
        let src_b = ManifestModuleSource {
            manifest: ManifestSource::new("b.erbm", ManifestCodec::encode(&db)),
            program: &provider,
        };

        let result = link_manifest_programs(
            &base,
            &[src_a, src_b],
            ResolverPolicy::LegacyLastWins,
            None,
            &[],
        )
        .unwrap();

        // sibling 提供者被最终 LSC 物理绑定：无残桩，_CALL.a = HELPER_B 绝对函数下标。
        assert_eq!(result.image.stub_count, 0);
        let helper_abs = result
            .image
            .functions
            .iter()
            .position(|f| f.name == "HELPER_B")
            .expect("HELPER_B 函数记录") as i32;
        let call = result
            .image
            .code_words
            .chunks_exact(4)
            .find(|w| w[0] == 22)
            .expect("存在 _CALL");
        assert_eq!(call[1], helper_abs);
        // 写回 ir Program 后调用字仍为物理下标。
        let out_call = result
            .program
            .code
            .iter()
            .find(|i| i.op == 22)
            .expect("写回 _CALL");
        let out_call_a = out_call.a;
        assert_eq!(out_call_a, helper_abs);
    }

    #[test]
    fn manifest_containers_entry_decodes_erbc_bytes_and_binds_sibling() {
        use rusera_vm_patch::manifest_codec::ManifestCodec;
        use rusera_vm_patch::model::ModuleDescriptor;

        // base / caller / provider 先构 IR 再编码成 erbc 容器字节（内存构造，不依赖语料）。
        let base = prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("BASEF", 0)],
            vec!["S"],
            vec![10],
        );
        let base_bytes = base.encode().unwrap();

        let caller = prog(
            vec![Inst::new(22, -1, 0, 0), Inst::new(23, -1, 0, 0)],
            vec![fn_info("CALLER_A", 0)],
            vec!["A"],
            vec![1],
        );
        let caller_bytes = caller.encode().unwrap();

        let provider = prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("HELPER_B", 0)],
            vec!["B"],
            vec![2],
        );
        let provider_bytes = provider.encode().unwrap();

        let mut da = ModuleDescriptor::default();
        da.package_id = "mod-a".to_string();
        da.external_calls = vec!["HELPER_B".to_string()];
        let mut db = ModuleDescriptor::default();
        db.package_id = "mod-b".to_string();

        let sources = vec![
            ManifestContainerSource {
                manifest: ManifestSource::new("a.erbm", ManifestCodec::encode(&da)),
                erbc: &caller_bytes,
                patch_overlay: false,
            },
            ManifestContainerSource {
                manifest: ManifestSource::new("b.erbm", ManifestCodec::encode(&db)),
                erbc: &provider_bytes,
                patch_overlay: false,
            },
        ];

        let result = link_manifest_containers(
            &base_bytes,
            &sources,
            ResolverPolicy::LegacyLastWins,
            None,
            &[],
        )
        .unwrap();

        // 字节容器解码 → manifest 装配 → 两阶段物理绑定 → 写回 Program。
        assert_eq!(result.image.stub_count, 0);
        let helper_abs = result
            .image
            .functions
            .iter()
            .position(|f| f.name == "HELPER_B")
            .expect("HELPER_B 函数记录") as i32;
        let call = result
            .image
            .code_words
            .chunks_exact(4)
            .find(|w| w[0] == 22)
            .expect("存在 _CALL");
        assert_eq!(call[1], helper_abs);
        assert_eq!(result.program.code.len(), 4); // base1 + caller2 + provider1
        assert_eq!(result.program.functions.len(), 3);
    }

    #[test]
    fn manifest_containers_entry_rejects_bad_base_bytes() {
        let err = link_manifest_containers(
            b"not-an-erbc-container",
            &[],
            ResolverPolicy::LegacyLastWins,
            None,
            &[],
        )
        .unwrap_err();
        assert!(err.contains("base erbc 容器解码失败"), "{err}");
    }

    #[test]
    fn containers_to_adapted_direct_bridge_matches_encode_roundtrip() {
        let base = prog(
            vec![Inst::new(26, 0, 1, 0), Inst::new(23, -1, 0, 0)],
            vec![fn_info("MAIN", 0)],
            vec!["direct-ok"],
            vec![],
        );
        let base_bytes = base.encode().unwrap();

        // 统一入口：容器字节 → 链接 → 直接 AdaptedImage（无 encode/decode 往返）。
        let linked = link_manifest_containers_to_adapted(
            &base_bytes,
            &[],
            ResolverPolicy::LegacyLastWins,
            None,
            &[],
        )
        .unwrap();
        assert_eq!(linked.adapted.entry_function_name(), "MAIN");
        assert!(linked.adapted.is_lazy());
        assert!(linked.adapted.flat().stmt_count_u() > 0);
        assert!(linked.descriptors.is_empty());

        // 直连 from_program 与旧 encode→from_bytes 往返产出同一 FlatImage。
        let result =
            link_manifest_containers(&base_bytes, &[], ResolverPolicy::LegacyLastWins, None, &[])
                .unwrap();
        let encoded = result.program.encode().unwrap();
        let direct = AdaptedImage::from_program(result.program).unwrap();
        let roundtrip = AdaptedImage::from_bytes(&encoded).unwrap();
        assert_eq!(direct.flat(), roundtrip.flat());
    }

    #[test]
    fn link_programs_to_adapted_direct_bridge_runs() {
        let base = prog(
            vec![Inst::new(26, 0, 1, 0), Inst::new(23, -1, 0, 0)],
            vec![fn_info("MAIN", 0)],
            vec!["mem-ok"],
            vec![],
        );
        let adapted =
            link_programs_to_adapted(&base, &[], ResolverPolicy::LegacyLastWins, None, None)
                .unwrap();
        assert_eq!(adapted.entry_function_name(), "MAIN");
        assert!(adapted.is_lazy());
        assert!(adapted.flat().stmt_count_u() > 0);
    }

    #[test]
    fn typed_manifest_failure_preserves_module_and_phase() {
        let base = prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("MAIN", 0)],
            vec![],
            vec![],
        );
        let module = prog(
            vec![Inst::new(23, -1, 0, 0)],
            vec![fn_info("M", 0)],
            vec![],
            vec![],
        );
        let bad = ManifestModuleSource {
            manifest: ManifestSource::new("broken-mod.erbm", vec![0, 1, 2, 3]),
            program: &module,
        };
        let error =
            link_manifest_programs_typed(&base, &[bad], ResolverPolicy::LegacyLastWins, None, &[])
                .expect_err("corrupt manifest must fail before linking");
        let phase = error.phase();
        match error {
            LinkError::ManifestDecode { module, .. } => {
                assert_eq!(module, "broken-mod.erbm");
            }
            other => panic!("wrong typed failure: {other:?}"),
        }
        assert_eq!(phase, "manifest-decode");
    }
}
