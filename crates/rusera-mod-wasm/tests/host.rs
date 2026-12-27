//! W15-M ③ ModuleHost 门面与 save 端口编排定向测试。
//!
//! 覆盖：空运行时持久化、快照持久化→卸载→新宿主恢复、端口失败传播、无快照全新装载。
//! store 端口（[`rusera_mod_wasm::host::ModStorePort`]）的具体实现跨 crate，
//! 由 kernel 接线 lane 接 rusera-vm-store（需组长接线），本文件只验证 save 编排。

use std::collections::BTreeMap;

use rusera_mod_sdk::abi::{
    ABI_VERSION, CAP_CONSOLE_WRITE, CAP_HANDLE_VAR, CAP_LOG, CAP_NOTIFY, CAP_SCHEDULE,
    CAP_VAR_READ, CAP_VAR_WRITE,
};
use rusera_mod_wasm::host::{HostError, HostPortError, ModuleHost, ModSavePort};
use rusera_mod_wasm::snapshot::ModSnapshot;

const HELLO_V1: &[u8] = include_bytes!("fixtures/hello_guest.wasm");

const ALL_CAPS: &[&str] = &[
    CAP_LOG,
    CAP_CONSOLE_WRITE,
    CAP_VAR_READ,
    CAP_VAR_WRITE,
    CAP_SCHEDULE,
    CAP_NOTIFY,
    CAP_HANDLE_VAR,
];

const HELLO_HOOKS: &[&str] = &[
    "ping",
    "greet",
    "counter",
    "reset_handle",
    "trap",
    "loop",
    "hog",
    "rogue",
    "bogus",
];

fn hello_manifest(id: &str) -> String {
    let caps = ALL_CAPS
        .iter()
        .map(|c| format!("\"{c}\""))
        .collect::<Vec<_>>()
        .join(",");
    let hooks = HELLO_HOOKS
        .iter()
        .map(|h| format!("\"{h}\""))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        concat!(
            "{{\"id\":\"{id}\",\"version\":\"1.0.0\",\"abi_version\":{abi},",
            "\"state_schema\":1,\"capabilities\":[{caps}],\"hooks\":[{hooks}],",
            "\"dependencies\":[],\"limits\":{{\"fuel_per_call\":2000000,",
            "\"memory_bytes\":4194304,\"max_commands_per_flush\":64}}}}"
        ),
        id = id,
        abi = ABI_VERSION,
        caps = caps,
        hooks = hooks,
    )
}

/// 内存 save 端口：模拟 kernel 侧 rusera-vm-save 实现。
struct MemSavePort {
    frames: BTreeMap<String, ModSnapshot>,
    fail: bool,
}

impl MemSavePort {
    fn new() -> Self {
        Self {
            frames: BTreeMap::new(),
            fail: false,
        }
    }
}

impl ModSavePort for MemSavePort {
    fn save_snapshots(&mut self, snapshots: &[ModSnapshot]) -> Result<(), HostPortError> {
        if self.fail {
            return Err(HostPortError::new("mem-save", "simulated backend failure"));
        }
        let mut next = self.frames.clone();
        for snapshot in snapshots {
            next.insert(snapshot.mod_id.clone(), snapshot.clone());
        }
        self.frames = next;
        Ok(())
    }

    fn load_snapshot(&mut self, mod_id: &str) -> Result<Option<ModSnapshot>, HostPortError> {
        if self.fail {
            return Err(HostPortError::new("mem-save", "simulated backend failure"));
        }
        Ok(self.frames.get(mod_id).cloned())
    }
}

#[test]
fn empty_host_persists_zero_snapshots() {
    let mut host = ModuleHost::new();
    let mut port = MemSavePort::new();
    assert_eq!(host.persist_all_snapshots(&mut port).unwrap(), 0);
    assert!(port.frames.is_empty());
}

#[test]
fn persist_snapshot_then_reload_with_saved_state() {
    let manifest = hello_manifest("hello.guest");

    // 第一代宿主：装载 → 跑一次 hook 产生状态 → 持久化。
    let mut host1 = ModuleHost::new();
    let gen = host1.load_mod(&manifest, HELLO_V1).unwrap();
    assert_eq!(gen, 1);
    let ping = host1.call_hook("hello.guest", "ping", &[]).unwrap();
    assert_eq!(ping.output, b"pong");

    let mut port = MemSavePort::new();
    let written = host1.persist_all_snapshots(&mut port).unwrap();
    assert_eq!(written, 1);
    let saved = port.frames.get("hello.guest").unwrap();
    assert_eq!(saved.generation, 1);
    assert_eq!(saved.state_schema, 1);
    // 快照信封可编码/解码（kernel 落盘字节形态）。
    let encoded = saved.encode().unwrap();
    let decoded = ModSnapshot::decode(&encoded).unwrap();
    assert_eq!(decoded, *saved);

    host1.unload_mod("hello.guest").unwrap();
    assert!(host1.mod_ids().is_empty());

    // 第二代宿主：从 save 端口恢复装载（首次 init + rusera_restore）。
    let mut host2 = ModuleHost::new();
    let gen2 = host2
        .load_mod_with_saved_state(&manifest, HELLO_V1, &mut port)
        .unwrap();
    assert_eq!(gen2, 1);
    assert_eq!(host2.generation("hello.guest"), Some(1));
    // 恢复后的实例可正常调用 hook。
    let ping2 = host2.call_hook("hello.guest", "ping", &[]).unwrap();
    assert_eq!(ping2.output, b"pong");
}

#[test]
fn persist_port_failure_is_reported_as_port_error() {
    let mut host = ModuleHost::new();
    host.load_mod(&hello_manifest("hello.guest"), HELLO_V1).unwrap();
    let mut port = MemSavePort::new();
    port.fail = true;
    let err = host.persist_all_snapshots(&mut port).unwrap_err();
    match err {
        HostError::Port(e) => assert_eq!(e.port, "mem-save"),
        other => panic!("期望 Port 错误，实际：{other:?}"),
    }
}

#[test]
fn load_with_failing_save_port_is_reported() {
    let mut host = ModuleHost::new();
    let mut port = MemSavePort::new();
    port.fail = true;
    let err = host
        .load_mod_with_saved_state(&hello_manifest("hello.guest"), HELLO_V1, &mut port)
        .unwrap_err();
    assert!(matches!(err, HostError::Port(_)));
}

#[test]
fn load_without_saved_snapshot_fresh_inits() {
    let mut host = ModuleHost::new();
    let mut port = MemSavePort::new();
    let gen = host
        .load_mod_with_saved_state(&hello_manifest("hello.guest"), HELLO_V1, &mut port)
        .unwrap();
    assert_eq!(gen, 1);
    assert_eq!(host.mod_ids(), vec!["hello.guest".to_string()]);
}
