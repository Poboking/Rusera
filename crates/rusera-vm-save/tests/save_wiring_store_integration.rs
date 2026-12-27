//! 真实 `VariableStore.aux` 上的存档接线集成回归（L03-P3-1 保留端口合同）。

use rusera_vm_save::mod_save::PackageChunk;
use rusera_vm_save::save_wiring::{
    GlobalSidecarSaveWiring, GlobalSidecarStoragePort, SaveWiring, SidecarChunkGroups,
    SidecarRestoreResult, SidecarSaveWiring, SidecarStoragePort, WiringInstallError,
};
use rusera_vm_save::{EmSaveSets, SaveConfig, SaveError, SidecarBinding};
use rusera_vm_store::VariableStore;

struct FixtureSidecarPort;

impl SidecarStoragePort for FixtureSidecarPort {
    fn capture_chunks(&self, _csv: &[u8]) -> SidecarChunkGroups {
        SidecarChunkGroups::default()
    }

    fn capture_rt2_bytes(
        &self,
        _binding: SidecarBinding,
        _active: &[PackageChunk],
        _orphan: &[PackageChunk],
    ) -> Result<Vec<u8>, SaveError> {
        Ok(Vec::new())
    }

    fn restore_rt2(&self, _bytes: &[u8], _binding: SidecarBinding) -> SidecarRestoreResult {
        SidecarRestoreResult::not_applied()
    }

    fn warn(&self, _message: &str) {}
}

struct FixtureGlobalSidecarPort;

impl GlobalSidecarStoragePort for FixtureGlobalSidecarPort {
    fn capture_global_chunks(&self) -> SidecarChunkGroups {
        SidecarChunkGroups::default()
    }

    fn capture_global_rt2_bytes(
        &self,
        _binding: SidecarBinding,
        _active: &[PackageChunk],
        _orphan: &[PackageChunk],
    ) -> Result<Vec<u8>, SaveError> {
        Ok(Vec::new())
    }

    fn restore_global_rt2(&self, _bytes: &[u8], _binding: SidecarBinding) -> bool {
        false
    }

    fn warn(&self, _message: &str) {}
}

fn config() -> SaveConfig {
    SaveConfig {
        use_save_folder: true,
        system_save_in_binary: true,
        compress_save_data: false,
        save_data_nos: 40,
    }
}

#[test]
fn save_and_sidecar_wiring_install_through_real_variable_store_aux() {
    let mut store = VariableStore::new_system(1);
    SaveWiring::install(&mut store.aux, config(), 40, EmSaveSets::EMPTY, Some(true)).unwrap();
    let installed = SaveWiring::of(&store.aux).expect("SaveWiring visible on real store.aux");
    assert_eq!(installed.save_data_nos, 40);
    assert_eq!(installed.script_version_defined, Some(true));

    let conflict = SaveWiring::install(
        &mut store.aux,
        config(),
        41,
        EmSaveSets::EMPTY,
        Some(true),
    )
    .unwrap_err();
    assert_eq!(
        conflict,
        WiringInstallError::ParameterConflict {
            slot: SaveWiring::AUX_SLOT,
            field: "save_data_nos",
        }
    );
    assert_eq!(SaveWiring::of(&store.aux).unwrap().save_data_nos, 40);

    let sidecar = SidecarSaveWiring::new(Box::new(FixtureSidecarPort), "sav")
        .with_port_fingerprint("fixture-sidecar/v1");
    SidecarSaveWiring::install(&mut store.aux, sidecar).unwrap();
    assert_eq!(
        SidecarSaveWiring::of(&store.aux)
            .unwrap()
            .port_fingerprint
            .as_deref(),
        Some("fixture-sidecar/v1")
    );

    let global = GlobalSidecarSaveWiring::new(Box::new(FixtureGlobalSidecarPort), "sav")
        .with_port_fingerprint("fixture-global/v1");
    GlobalSidecarSaveWiring::install(&mut store.aux, global).unwrap();
    assert_eq!(
        GlobalSidecarSaveWiring::of(&store.aux)
            .unwrap()
            .port_fingerprint
            .as_deref(),
        Some("fixture-global/v1")
    );

    // aux 接线不改变量定义/存储面；真实 store 仍可正常定位系统变量。
    assert!(store.def_id("GLOBAL").is_some());
    assert!(SidecarSaveWiring::uninstall(&mut store.aux));
    assert!(GlobalSidecarSaveWiring::uninstall(&mut store.aux));
    assert!(SidecarSaveWiring::of(&store.aux).is_none());
    assert!(GlobalSidecarSaveWiring::of(&store.aux).is_none());
    assert_eq!(SaveWiring::of(&store.aux).unwrap().save_data_nos, 40);
}
