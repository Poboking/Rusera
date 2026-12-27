//! 语义模块名与旧波次路径兼容别名的外部可见性回归。
//!
//! 旧路径仅以 `#[doc(hidden)] pub use` 保留；外部调用方仍可编译并得到同一类型。

fn type_name<T: ?Sized>() -> &'static str {
    std::any::type_name::<T>()
}

#[test]
fn old_wave_module_paths_are_external_aliases_of_semantic_modules() {
    assert_eq!(
        type_name::<rusera_vm_save::w25_l5_save_codec::SaveCodec>(),
        type_name::<rusera_vm_save::save_codec::SaveCodec>()
    );
    assert_eq!(
        type_name::<rusera_vm_save::w25_l5_save_diagnostics::SaveDiagnostics>(),
        type_name::<rusera_vm_save::save_diagnostics::SaveDiagnostics>()
    );
    assert_eq!(
        type_name::<rusera_vm_save::w25_l5_save_transaction::SaveTransaction<'static>>(),
        type_name::<rusera_vm_save::save_transaction::SaveTransaction<'static>>()
    );
    assert_eq!(
        type_name::<rusera_vm_save::w25_l5_nio_save_transaction_io::NioSaveTransactionIo<'static>>(),
        type_name::<rusera_vm_save::nio_save_transaction_io::NioSaveTransactionIo<'static>>()
    );
    assert_eq!(
        type_name::<rusera_vm_save::w25_l5_save_transaction_io::SaveTransactionIoError>(),
        type_name::<rusera_vm_save::save_transaction_io::SaveTransactionIoError>()
    );
    assert_eq!(
        type_name::<rusera_vm_save::w25_l5_save_plan_executor::SavePlanExecutor<'static>>(),
        type_name::<rusera_vm_save::save_plan_executor::SavePlanExecutor<'static>>()
    );
    assert_eq!(
        type_name::<rusera_vm_save::w25_l5_save_wiring::SaveWiring>(),
        type_name::<rusera_vm_save::save_wiring::SaveWiring>()
    );
    assert_eq!(
        type_name::<rusera_vm_save::w26_l5_save_service_pure::EntityRefDeclMap>(),
        type_name::<rusera_vm_save::save_service_pure::EntityRefDeclMap>()
    );
    assert_eq!(
        type_name::<rusera_vm_save::w28_l5_vars_snapshot::VarsSnapshot>(),
        type_name::<rusera_vm_save::vars_snapshot::VarsSnapshot>()
    );
}

#[test]
fn pure_codec_reexports_keep_legacy_types_paths_and_dispatch_identity() {
    use std::any::TypeId;

    macro_rules! same_type {
        ($legacy:ty, $codec:ty) => {
            assert_eq!(TypeId::of::<$legacy>(), TypeId::of::<$codec>());
        };
    }

    same_type!(rusera_vm_save::Save, rusera_vm_save_codec::model::Save);
    same_type!(rusera_vm_save::BinarySave, rusera_vm_save_codec::model::BinarySave);
    same_type!(rusera_vm_save::TextSave, rusera_vm_save_codec::model::TextSave);
    same_type!(rusera_vm_save::SaveError, rusera_vm_save_codec::error::SaveError);
    same_type!(rusera_vm_save::GameBaseData, rusera_vm_save_codec::compat::GameBaseData);
    same_type!(
        rusera_vm_save::DeclaredEntityRef,
        rusera_vm_save_codec::entity_ref::DeclaredEntityRef
    );
    same_type!(
        rusera_vm_save::mod_save::PackageChunk,
        rusera_vm_save_codec::mod_save::PackageChunk
    );
    same_type!(
        rusera_vm_save::entity::EntityKernel,
        rusera_vm_save_codec::entity::EntityKernel
    );
    same_type!(
        rusera_vm_save::text::TextRegistry,
        rusera_vm_save_codec::text::TextRegistry
    );
    same_type!(
        rusera_vm_save::text::TextSaveData,
        rusera_vm_save_codec::text::TextSaveData
    );

    let old_decode: fn(&[u8]) -> Result<rusera_vm_save::Save, rusera_vm_save::SaveError> =
        rusera_vm_save::decode;
    let codec_decode: fn(&[u8]) -> Result<rusera_vm_save_codec::Save, rusera_vm_save_codec::SaveError> =
        rusera_vm_save_codec::decode;
    let old_encode: fn(&rusera_vm_save::Save) -> Vec<u8> = rusera_vm_save::encode;
    let codec_encode: fn(&rusera_vm_save_codec::Save) -> Vec<u8> = rusera_vm_save_codec::encode;

    let raw = b"plain textual fallback";
    let decoded = old_decode(raw).expect("legacy decode");
    assert!(matches!(decoded, rusera_vm_save::Save::Text(_)));
    assert_eq!(old_encode(&decoded), raw);
    let decoded_by_codec = codec_decode(raw).expect("codec decode");
    assert_eq!(decoded_by_codec, decoded);
    assert_eq!(codec_encode(&decoded_by_codec), raw);
}
