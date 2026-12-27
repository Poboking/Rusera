//! 存档宿主层：持久化二进制/文本编解码与实体内核由纯 crate
//! [`rusera_vm_save_codec`] 提供；本 crate 承载 store 桥接、槽位/全局端口、
//! 宿主文件系统适配、迁移与崩溃事务恢复。对外公开路径经 `rusera-vm-save` 兼容层导出。

#![forbid(unsafe_code)]

pub mod bridge;
mod em_save_sets;
// 兼容层内部仍使用 `crate::{compat,container,entity_ref,error,model,string}`，
// 同时从根路径 re-export 原公共 API。纯模块本体位于 save-codec。
use rusera_vm_save_codec::{compat, container, entity_ref, error, model, string};
pub(crate) use rusera_vm_save_codec::value_codec;
pub use rusera_vm_save_codec::{entity, mod_save, text};
pub mod fs_global;
// W18-L3：宿主端口真实实现下沉（原 rusera-realturn 胶水）：SaveFilePort / CharacterPort。
pub mod character_port;
pub mod character_port_fs;
pub mod save_file_port;
pub mod fs_port;
pub mod fs_atomic;
pub mod fs_save_facade;
pub mod inventory;
pub mod migration;
pub mod probe;
pub mod recovery;
mod sidecar;
pub mod slot_service;
// W28-L5r7：文本 global.sav（systemSaveInBinary=false）store ↔ TextSaveData 全链。
pub mod text_global;
pub mod text_normal;
pub(crate) mod text_store_map;
pub use text_global::{
    capture_text_global, capture_text_global_bytes, global_text_registry, load_text_global,
    load_text_global_checked,
};

// ===== 存档诊断 / 事务 / 执行器（语义模块名；旧波次路径以 doc(hidden) 别名保留兼容）=====
pub mod save_diagnostics;
pub use save_diagnostics::{
    SaveDiagnostics, SaveFailure, FailureObserver, ALERT_COOLDOWN_MS, ALERT_COOLDOWN_MINUTES,
    PREFIX as SAVE_DIAG_PREFIX, RING_CAPACITY as SAVE_DIAG_RING,
};
pub mod save_transaction_io;
pub mod save_plan_executor;
pub mod save_transaction;
pub mod nio_save_transaction_io;
pub mod save_codec;
pub mod save_wiring;
// SaveService 纯裁决段（分片合并 / entity-ref 声明抓取合并与恢复对账）。
pub mod save_service_pure;
// SaveService 完整编排状态机（实体图/虚拟 NO/注册表/变量槽 commit 顺序）。
pub mod save_service;
// SaveCapture 未认领切片透传规划 + 角色块切片计划 + EM 名过滤（bridge 未覆盖段）。
pub mod save_capture;
// VARS 快照节字节装配（diag VarsFace.bytes 的 save 侧纯供应）。
pub mod vars_snapshot;
pub use vars_snapshot::{
    assemble_vars_snapshot, assemble_vars_snapshot_from_save, vars_compressed, vars_encoding,
    VarsSnapshot, VarsFaceParts,
};
// ---- 旧波次模块路径兼容别名（新代码用语义名；保留到外部调用点迁移完毕）----
#[doc(hidden)]
pub use nio_save_transaction_io as w25_l5_nio_save_transaction_io;
#[doc(hidden)]
pub use save_codec as w25_l5_save_codec;
#[doc(hidden)]
pub use save_diagnostics as w25_l5_save_diagnostics;
#[doc(hidden)]
pub use save_plan_executor as w25_l5_save_plan_executor;
#[doc(hidden)]
pub use save_transaction as w25_l5_save_transaction;
#[doc(hidden)]
pub use save_transaction_io as w25_l5_save_transaction_io;
#[doc(hidden)]
pub use save_wiring as w25_l5_save_wiring;
#[doc(hidden)]
pub use save_service_pure as w26_l5_save_service_pure;
#[doc(hidden)]
pub use vars_snapshot as w28_l5_vars_snapshot;

pub use save_transaction_io::{
    MemorySaveTransactionIo, SaveIoErrorKind, SaveTransactionIo, SaveTransactionIoError, AVAILABLE_UNKNOWN,
    sha256_hex as save_transaction_sha256_hex,
};
pub use save_plan_executor::{SaveExecutionResult, SavePlanError, SavePlanExecutor, SavePlanStage};
pub use save_transaction::{
    ExecuteResult, MemberSpec, RecoveryResult, SaveRequest, SaveTransaction, SaveTransactionError,
    SaveTransactionErrorKind,
};
pub use nio_save_transaction_io::NioSaveTransactionIo;
pub use save_codec::SaveCodec;
pub use save_wiring::{
    GlobalSidecarSaveWiring, GlobalSidecarStoragePort, SaveWiring, SidecarChunkGroups,
    SidecarRestoreResult, SidecarSaveWiring, SidecarStoragePort, CrossDeviceSidecarStoragePort,
    WiringInstallError,
};
pub use save_service_pure::{
    declarations_for_save, merge_chunks, reconcile_active_declarations, EntityRefDeclMap,
};
// SaveService 完整编排 + SaveCapture 未认领切片规划公共面。
pub use save_service::{
    EntityRefVariableChange, EntityRefVariableGateway, GlobalRestoreOutcome,
    GlobalRestorePreparation, GlobalRestoreReady, ModCsvInjectionPlan, RestoreOutcome,
    SaveService, SlotRestorePreparation, SlotRestoreReady,
};
pub use save_capture::{
    build_chara_plan, em_declared_name_set, filter_unclaimed_em, passthrough_error,
    select_em, select_top_level, CharaSliceDropDiagnostic, CharaSlicePhase, CharaSlicePlan,
    PassthroughSelection, UnclaimedCharaSlice, UnclaimedRawSlice, UnclaimedSliceSource,
};

// ===== W20 新模块声明预留段（只在本 lane 标记行下方追加本 lane 的 `mod w20_lN...;`） =====
// [W20-L1]
mod game_save;
pub use game_save::FsGameSave;
//
//
// [W20-L5]
//
//
// ===== W20 新模块声明预留段（只在本 lane 标记行下方追加本 lane 的 `mod w20_lN...;`） end =====

pub use compat::{check_version, unique_code_equal_to, GameBaseData};
pub use container::{
    decode_binary, decode_filtered, encode_filtered, encode_filtered_payload, gzip_output_limit,
    inspect_container, is_container_shell, ContainerShell,
};
pub use em_save_sets::{
    parse_em_save_sets, parse_em_save_sets_from_bytes, EmDataNames, EmSaveSets,
};
pub use entity_ref::{
    decode as decode_entity_refs, encode as encode_entity_refs, DeclaredEntityRef,
    EntityRefScope,
};
pub use error::{ErrorKind, SaveError};
pub use character_port::FsCharacterPort;
pub use fs_global::{global_path, FsGlobalSave, SaveConfig};
pub use fs_save_facade::{FsSaveFacade, SlotBytesWrite};
pub use save_file_port::FsSaveFilePort;
pub use sidecar::decode as decode_sidecar;
pub use sidecar::{SidecarBinding, SidecarSaveBundle, SidecarStateSegments};
pub use slot_service::{
    load_slot, restore_slot_backup, save_slot, BackupPolicy, SlotBackup, SlotLoadOutcome,
    SlotLoadRequest, SlotSaveError, SlotSaveOutcome, SlotSaveRequest,
};
pub use string::SaveString;
pub use text::{
    decode_detected_text, format_double_g, read_text, read_text_default, write_text,
    write_text_default, TextCharset, TextEntry, TextExtensionSegments, TextFileKind,
    TextReadOptions, TextRegistry, TextSaveData, TextStorage, TextVarDef, TextVarType,
    TextWriteOptions,
};
pub use model::*;
pub use rusera_vm_save_codec::{decode, decode_with_limits, encode};

#[cfg(test)]
mod module_path_tests {
    fn type_name<T: ?Sized>() -> &'static str {
        std::any::type_name::<T>()
    }

    #[test]
    fn semantic_module_names_keep_doc_hidden_wave_path_aliases() {
        assert_eq!(
            type_name::<crate::save_codec::SaveCodec>(),
            type_name::<crate::w25_l5_save_codec::SaveCodec>()
        );
        assert_eq!(
            type_name::<crate::save_diagnostics::SaveDiagnostics>(),
            type_name::<crate::w25_l5_save_diagnostics::SaveDiagnostics>()
        );
        assert_eq!(
            type_name::<crate::save_transaction::SaveTransaction>(),
            type_name::<crate::w25_l5_save_transaction::SaveTransaction>()
        );
        assert_eq!(
            type_name::<crate::nio_save_transaction_io::NioSaveTransactionIo>(),
            type_name::<crate::w25_l5_nio_save_transaction_io::NioSaveTransactionIo>()
        );
        assert_eq!(
            type_name::<crate::vars_snapshot::VarsSnapshot>(),
            type_name::<crate::w28_l5_vars_snapshot::VarsSnapshot>()
        );
        assert_eq!(
            type_name::<crate::save_service_pure::EntityRefDeclMap>(),
            type_name::<crate::w26_l5_save_service_pure::EntityRefDeclMap>()
        );
        assert_eq!(
            type_name::<crate::save_plan_executor::SavePlanExecutor<'static>>(),
            type_name::<crate::w25_l5_save_plan_executor::SavePlanExecutor<'static>>()
        );
        assert_eq!(
            type_name::<crate::save_transaction_io::SaveTransactionIoError>(),
            type_name::<crate::w25_l5_save_transaction_io::SaveTransactionIoError>()
        );
        assert_eq!(
            type_name::<crate::save_wiring::SaveWiring>(),
            type_name::<crate::w25_l5_save_wiring::SaveWiring>()
        );
        assert_eq!(
            type_name::<crate::save_wiring::WiringInstallError>(),
            type_name::<crate::w25_l5_save_wiring::WiringInstallError>()
        );
    }
}
