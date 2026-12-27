//! Legacy patch-artifact compatibility boundary (K8a / M5a).
//!
//! Pure-Rust readers/writers for the patch-side asset formats of the Kotlin
//! kernel, placed in the boundary layer:
//!
//! - `patch-format.yaml` text header (`PatchHeader.kt`), including the
//!   optional `private-dims` and `function-metas` sections;
//! - the RT2 self-designed `ERBM` / `ERBC` module container
//!   (`ModuleContainer.kt`) with its relocation machine table
//!   (`OpcodeRelocation.kt`).
//!
//! 链接边界（W15-M ①）：[`linker::ModuleLinker`] 在 ERBM 容器模型上做确定性基址分配、
//! 导入符号解析与池重定位应用，产出 [`linker::LinkedImage`]（含 [`container::LinkedSegments`]
//! 三段）。本 crate 仍不构造 kernel `Program`、不执行 ERB；`_CALL.a` 的 super/外部导入
//! 语义决议依赖 kernel `SymbolCatalog`，属 mod 链装配接线（见 linker 模块 KDoc 与交付报告）。

#![forbid(unsafe_code)]

pub mod container;
pub mod error;
pub mod header;
pub mod le;
pub mod linker;
mod opcodes;

// ===== 领域模块：签名目录/指纹、屏幕引用、设置声明、调用重定位、外部导入表 =====
// 文件按长期职责命名；以下别名仅为外部调用方保留旧波次路径，新代码使用领域名。
pub mod signature_catalog;
pub mod link_fingerprint;
pub mod screen_manifest_ref;
pub mod setting_declaration;
pub mod call_relocation;
pub mod import_table;
pub use call_relocation as w26_l5_call_relocation;
pub use import_table as w26_l5_external_import_table;
pub use link_fingerprint as w25_l5_link_fingerprint;
pub use screen_manifest_ref as w25_l5_screen_manifest_ref;
pub use setting_declaration as w25_l5_setting_declaration;
pub use signature_catalog as w25_l5_base_signature_catalog;

// ===== W28-L4 Kotlin patch 包完整 Rust 化（声明域 / Manifest 编解码 / 链接定序）=====
// 规范域模型（ModuleDescriptor + 全部声明类型 + requires 版本语法 + NamePolicy）。
pub mod model;
// 签名规范串**写侧**（Kotlin SignatureExport.kt 的渲染移植；读侧在 signature_catalog）。
// 契约理由：签名指纹是链接期 ABI 闸的输入，内核与编译器必须同算法 ⇒ 渲染与解析同住本 crate。
pub mod signature_render;
// freeze 期角色变量出厂布局只读表（DeclarationRegistry chara 派生）。
pub mod chara_layout;
// RT2MANIFEST/3..11 确定性编解码（ManifestCodec.kt 全量）。
pub mod manifest_codec;
// 链接请求级 Kahn 就绪优先级定序（ModuleLinkOrder.kt）。
pub mod link_order;
// 声明事务注册表 + 冻结快照（DeclarationRegistry.kt）。
pub mod declaration_registry;
// 字节流/已解码描述符 → 冻结快照的装载器（ManifestLoader.kt）。
pub mod manifest_loader;
mod jdk_fdbig;
/// Pure-Rust JDK17 `FloatingDecimal` compatibility formatter (shared by patch headers and kernel text).
pub mod jdk_floating_decimal;
pub use jdk_floating_decimal::to_java_format;

pub use error::{PatchError, PatchErrorKind};
pub use linker::{
    DuplicateExportPolicy, FunctionRelocationPolicy, LinkedImage, ModuleBase, ModuleLayout, ModuleLinker, LinkOptions,
    LinkOrderPolicy, ResolvedImport,
};
pub use signature_catalog::{
    decode as decode_signature, fingerprint as signature_fingerprint, parse as parse_signature_table,
    signature_hash_of, strip_signature_section, SigDefault, SigParam, Signature, SECTION as SIGNATURE_SECTION,
    RECORD as SIGNATURE_RECORD,
};
pub use link_fingerprint::{
    compute as compute_link_fingerprint, FingerprintCharaRoute, FingerprintComponentField, FingerprintComponentSchema, FingerprintCsvKeywordPatch,
    FingerprintCsvValuePatch, FingerprintDimSpec, FingerprintEntityArchetype, FingerprintManifest, LinkFingerprintInputs, FingerprintRelationshipSchema,
};
pub use screen_manifest_ref::ScreenManifestRef;
pub use setting_declaration::{SettingDeclError, SettingDeclaration, SettingType};
pub use call_relocation::{
    external_index_of, external_sentinel, is_external_sentinel, resolve_call, CallOutcome,
    CallRelocationError, ImportEntryView, ImportTableView, SuperCatalog, CALL_SUPER_SENTINEL,
    DIRECT_CALL_FLAG, IMPORT_INDEX_MAX, TRY_CALL_SUPER_SENTINEL,
};
pub use import_table::{
    resolve_external_imports, ExternalImportTable, ImportResolutionError, PackageImports,
    ResolvedImport as ExternalResolvedImport, UnresolvedImport as ExternalUnresolvedImport,
};

// ===== 规范声明面（模型类型与指纹快照 DTO 名字明确隔离，不再同名）=====
// 指纹快照专属 DTO 全部带 `Fingerprint` 前缀并在根导出；规范声明类型走 `model::*`，
// 两套类型不再同名，快照与全保真模型边界清晰。
pub use model::{
    BuiltinPhases, CharaRouteDeclaration, ComponentFieldSpec, ComponentFieldType, CsvPatchOp,
    DeclaredEntityRef, DeclaredJobTemplate, EntityRefScope, HookDeclaration, HookPhase,
    InteractionHookDeclaration, InteractionPhase, JobCatchUp, JobDeclaration, JobTemplateDeclaration,
    ModelError, ModuleDescriptor, NamePolicy, NativeCharaField, OverridePolicy, PhaseDeclaration,
    RequiresConstraint, DeclarationScope, WriteGrantDeclaration,
};
pub use manifest_codec::{
    close_decode_scope, ensure_decode_scope, is_decode_scope_open, open_decode_scope, set_probe,
    DecodeProbe, ManifestCodec, ManifestFormatException,
};
pub use link_order::{LinkOrder, LinkOrderException, ModuleLinkOrder};
pub use declaration_registry::{
    CharaFieldRouteDomain, CsvCellKey, CsvCellPlan, CsvKeywordBinding, CsvValueWriter,
    DeclarationConflict, DeclarationConflictException, DeclarationDomain, DeclarationRegistry,
    DeclarationRegistryError, DeclarationSite, DeclarationSnapshot, DeclaredArchetype,
    DeclaredCharaFieldRoute, DeclaredComponentSchema, DeclaredGlobalDim, DeclaredHook,
    DeclaredInteractionHook, DeclaredJob, DeclaredPhase, DeclaredRelationship, MIRROR_SCHEMA_NAME,
};
pub use manifest_loader::{ManifestLoadError, ManifestLoader, ManifestSource};

// ===== W28-L3 程序级 patch 链接（core/patch 余件；零依赖 DTO/trait 注入）=====
// LSC 候选装配（LinkCandidateAssembler.kt）：函数窗口稠密分配 + 模块候选下标改写。
pub mod link_candidate_assembler;
// 缺名残桩（MissingCallStub.kt，S9 改判 L3）：3 指令微函数指令字与元数据。
pub mod missing_call_stub;
// 零基线模块契约（LinkableModule.kt）：六基线 / 函数表同长 / 稠密 0 基下标形状闸。
pub mod linkable_module;
// 补丁产物（PatchArtifacts.kt）：文本头 + 内嵌完整 .erbc，read/of/write/checkAgainst。
pub mod patch_artifacts;
// 程序级链接编排（core/patch/ModuleLinker.kt kernel 装配面：零基线模块 + LSC + 残桩）。
pub mod program_module_linker;
// 字级指令重写（OpcodeRelocation 池平移 + _CALL 语义决议）。
pub mod instruction_rewriter;
// 链接/装载期字级边界预检（checkPoolIndexBounds / requireJumpTargets）。
pub mod link_validation;
// ir::Program → 链接器 DTO 转换桥（W28-L3 任务 3）。
pub mod ir_bridge;
pub use instruction_rewriter::{
    classify as classify_operand_pool, rewrite_function_words, PoolRef, RewriteContext,
    RewriteOffsets, RewriteReport,
};
pub use link_validation::{
    check_pool_index_bounds, require_jump_targets, JumpFunctionLike, LinkValidationError,
    PoolBoundsView,
};

pub use link_candidate_assembler::{
    assemble as assemble_module_candidates, base_candidates, function_starts_for, CandidateAssembleError,
    CandidateMeta, ModuleCandidateSource, SymbolCandidate,
};
pub use linkable_module::{LinkableModule, LinkableModuleError, ProgramBases};
pub use missing_call_stub::{
    func_meta as missing_stub_func_meta, function_info as missing_stub_function_info,
    words as missing_stub_words, StubFunctionInfo, INSTRUCTIONS as MISSING_CALL_INSTRUCTIONS,
    KEY_PREFIX as MISSING_CALL_KEY_PREFIX, OWNER_ID as MISSING_CALL_OWNER_ID,
    POSITION as MISSING_CALL_POSITION, WORDS as MISSING_CALL_WORDS,
};
pub use patch_artifacts::{patch_base_identity, PatchArtifacts};
pub use signature_render::{
    default_literal, default_none, default_raw, encode_b64_url, export as export_signatures,
    is_canonical as is_canonical_signature, param_of, param_type_code, render as render_signature,
    return_channel_code_of, ReturnChannel as SignatureReturnChannel, VERSION as SIGNATURE_VERSION,
};
pub use program_module_linker::{
    BaseProgramInput, LinkedFunctionRecord, LinkedProgramImage, PoolCounts, ProgramLinkError,
    ProgramModuleInput, ProgramModuleLinker,
};
