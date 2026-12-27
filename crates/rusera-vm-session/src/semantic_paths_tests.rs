//! L18-P3-3: public re-exports and their semantic module paths denote the same
//! Rust types. `type_name` also pins the canonical defining module so a future
//! accidental parallel wrapper type or wave-number alias split fails here.

use std::any::{type_name, TypeId};

#[test]
fn semantic_module_paths_and_public_reexports_share_type_identity() {
    macro_rules! same_type {
        ($public:ty, $semantic:ty) => {{
            assert_eq!(
                TypeId::of::<$public>(),
                TypeId::of::<$semantic>(),
                "public re-export and semantic module path must be the same type"
            );
        }};
    }

    same_type!(
        crate::ConsoleTextBox,
        crate::console_textbox::ConsoleTextBox
    );
    assert_eq!(
        type_name::<crate::ConsoleTextBox>(),
        "rusera_vm_session::console_textbox::ConsoleTextBox"
    );

    same_type!(
        crate::ConsoleBuiltinHostConfig,
        crate::console_host::ConsoleBuiltinHostConfig
    );
    assert_eq!(
        type_name::<crate::ConsoleBuiltinHostConfig>(),
        "rusera_vm_session::console_host::ConsoleBuiltinHostConfig"
    );

    same_type!(crate::RootedFileOps, crate::boot_hosts::RootedFileOps);
    assert_eq!(
        type_name::<crate::RootedFileOps>(),
        "rusera_vm_session::boot_hosts::RootedFileOps"
    );
    same_type!(
        crate::ConfigOverrideLayer,
        crate::boot_hosts::ConfigOverrideLayer
    );

    same_type!(crate::SessionIdentity, crate::game_session::SessionIdentity);
    assert_eq!(
        type_name::<crate::SessionIdentity>(),
        "rusera_vm_session::game_session::SessionIdentity"
    );
    same_type!(crate::SessionAssembly, crate::game_session::SessionAssembly);
    same_type!(
        crate::SessionRuntimeConfig,
        crate::game_session::SessionRuntimeConfig
    );
    same_type!(crate::SessionUiConfig, crate::game_session::SessionUiConfig);
    same_type!(crate::NoSaveSystemOps, crate::game_session::NoSaveSystemOps);

    same_type!(
        crate::SessionHostPorts,
        crate::session_ports::SessionHostPorts
    );
    assert_eq!(
        type_name::<crate::SessionHostPorts>(),
        "rusera_vm_session::session_ports::SessionHostPorts"
    );
    same_type!(
        crate::ComposedStoreReset,
        crate::session_ports::ComposedStoreReset
    );
    same_type!(
        dyn crate::GameDataResetPort,
        dyn crate::session_ports::GameDataResetPort
    );
}
