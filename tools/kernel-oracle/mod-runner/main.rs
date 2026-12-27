//! `mod-vectors` — M5b/K8b WASM-only mod 运行时的金标向量回放器（V1 oracle §4.6）。
//!
//! 向量来源：`crates/rusera-mod-wasm/tests/e2e.rs` 的 11 个 e2e 金标行为，逐步骤展开成
//! `fixtures/kernel-vectors/mod/manifest.tsv`；guest wasm 夹具复制在
//! `fixtures/kernel-vectors/mod/wasm/`（见 README.md 的来源与 sha256）。
//!
//! 用法：
//!   mod-vectors <manifest.tsv> [--wasm-dir DIR]     回放并逐行比对，exit 0 全过 / 1 有 FAIL / 3 夹具缺失
//!   mod-vectors --emit [--wasm-dir DIR]             从当前运行时重新导出整张 manifest.tsv（到 stdout）
//!
//! 每行 = case_id / step / guest / wasm_sha256 / abi / op / hook / input_hex / caps / limits /
//! expect(JSON 子集) / note。runner 用真实 `ModRuntime`（wasmi 2.0.6 + 内建 MockHost/World）
//! 场景化执行该 case，把每一步的观测对象与 expect 做递归子集比对。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use rusera_mod_sdk::abi::{
    ABI_VERSION, CAP_CONSOLE_WRITE, CAP_HANDLE_VAR, CAP_LOG, CAP_NOTIFY, CAP_SCHEDULE,
    CAP_VAR_READ, CAP_VAR_WRITE,
};
use rusera_mod_sdk::{encode_commands, Command};
use rusera_mod_wasm::manifest::{LoadOrderError, ManifestError};
use rusera_mod_wasm::runtime::{HookResult, ModError, ModRuntime};
use rusera_mod_wasm::snapshot::{ModSnapshot, SnapshotError, SnapshotMigrator};
use serde_json::{json, Map, Value};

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
const PROBE_HOOKS: &[&str] = &["open", "raw_get", "raw_set", "emit", "oob", "bad_op"];
const DEFAULT_FUEL: u64 = 2_000_000;
const DEFAULT_MEM: usize = 4 * 1024 * 1024;
const DEFAULT_MAX_CMDS: usize = 64;

const CAPS_ALL_S: &str = "log,console.write,var.read,var.write,schedule,notify,handle.var";
const LIM_DEFAULT_S: &str = "fuel=2000000,mem=4194304,cmds=64";

const ALL_CASES: &[&str] = &[
    "e2e_full_chain",
    "e2e_hot_replace_migration",
    "e2e_hot_replace_failure",
    "e2e_fuel_exhaustion",
    "e2e_memory_quota",
    "e2e_capability_whitelist",
    "e2e_trap_and_reload",
    "e2e_dependencies_load_order",
    "e2e_abi_schema_validation",
    "e2e_handle_isolation",
    "e2e_raw_command_wire",
];

fn case_source(case: &str) -> &'static str {
    match case {
        "e2e_full_chain" => "e2e.rs::e2e_full_chain_load_hook_handle_commandbuffer_snapshot",
        "e2e_hot_replace_migration" => "e2e.rs::e2e_hot_replace_with_semantic_snapshot_migration",
        "e2e_hot_replace_failure" => "e2e.rs::e2e_hot_replace_failure_keeps_old_generation",
        "e2e_fuel_exhaustion" => "e2e.rs::e2e_fuel_exhaustion_isolates_and_poisons_instance",
        "e2e_memory_quota" => "e2e.rs::e2e_memory_quota_limits_growth_and_isolates",
        "e2e_capability_whitelist" => "e2e.rs::e2e_capability_whitelist_and_denial_audit",
        "e2e_trap_and_reload" => "e2e.rs::e2e_trap_isolated_and_unload_reload",
        "e2e_dependencies_load_order" => "e2e.rs::e2e_dependencies_and_load_order",
        "e2e_abi_schema_validation" => "e2e.rs::e2e_abi_schema_and_manifest_validation_at_load",
        "e2e_handle_isolation" => "e2e.rs::e2e_handle_isolation_across_mods_and_ops",
        "e2e_raw_command_wire" => "e2e.rs::e2e_raw_command_wire_validation",
        _ => "",
    }
}

// ---------------------------------------------------------------------------
// WASM 夹具
// ---------------------------------------------------------------------------

struct Wasm {
    hello: Vec<u8>,
    hello_v2: Vec<u8>,
    probe: Vec<u8>,
}

impl Wasm {
    fn load(dir: &Path) -> Result<Self, String> {
        let read = |name: &str| -> Result<Vec<u8>, String> {
            let p = dir.join(name);
            std::fs::read(&p).map_err(|e| format!("wasm fixture missing/unreadable: {}: {e}", p.display()))
        };
        Ok(Self {
            hello: read("hello_guest.wasm")?,
            hello_v2: read("hello_guest_v2.wasm")?,
            probe: read("probe_guest.wasm")?,
        })
    }

    fn get(&self, name: &str) -> Option<&[u8]> {
        match name {
            "hello_guest.wasm" => Some(&self.hello),
            "hello_guest_v2.wasm" => Some(&self.hello_v2),
            "probe_guest.wasm" => Some(&self.probe),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// manifest 与步骤模型
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Row {
    case_id: String,
    step: usize,
    guest: String,
    wasm_sha256: String,
    abi: u32,
    op: String,
    hook: String,
    input_hex: String,
    caps: String,
    limits: String,
    expect: Value,
    _note: String,
}

struct Step {
    guest: &'static str,
    op: &'static str,
    hook: &'static str,
    input: Vec<u8>,
    caps: String,
    limits: String,
    obs: Value,
}

fn step(guest: &'static str, op: &'static str, hook: &'static str, input: &[u8], caps: &str, limits: &str, obs: Value) -> Step {
    Step {
        guest,
        op,
        hook,
        input: input.to_vec(),
        caps: caps.to_string(),
        limits: limits.to_string(),
        obs,
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn le_i64(bytes: &[u8]) -> i64 {
    i64::from_le_bytes(bytes[..8].try_into().unwrap())
}

fn le_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes[..8].try_into().unwrap())
}

fn caps_str(caps: &[&str]) -> String {
    caps.join(",")
}

// ---------------------------------------------------------------------------
// 观测辅助
// ---------------------------------------------------------------------------

fn world_base(rt: &ModRuntime) -> Map<String, Value> {
    let mut m = Map::new();
    {
        let w = rt.world_borrow();
        m.insert("console".into(), json!(w.console()));
        m.insert("affection".into(), json!(w.var("affection")));
        m.insert(
            "handles".into(),
            json!(w
                .handles()
                .values()
                .map(|h| json!({
                    "id": h.id,
                    "mod_id": h.mod_id,
                    "generation": h.generation,
                    "kind": h.kind,
                    "name": h.name,
                }))
                .collect::<Vec<_>>()),
        );
        m.insert(
            "denied".into(),
            json!(w
                .denied()
                .iter()
                .map(|d| json!({
                    "mod_id": d.mod_id,
                    "generation": d.generation,
                    "action": d.action,
                    "capability": d.capability,
                }))
                .collect::<Vec<_>>()),
        );
        m.insert("applied".into(), json!(w.applied_commands()));
        m.insert("scheduled".into(), json!(w.scheduled()));
        m.insert("notifications".into(), json!(w.notifications()));
        m.insert("logs".into(), json!(w.logs()));
    }
    let ids = rt.mod_ids();
    m.insert("mod_ids".into(), json!(ids));
    let gens: BTreeMap<String, u64> = ids
        .iter()
        .filter_map(|id| rt.generation(id).map(|g| (id.clone(), g)))
        .collect();
    m.insert("gens".into(), json!(gens));
    let mem: BTreeMap<String, usize> = ids
        .iter()
        .filter_map(|id| rt.memory_size_bytes(id).map(|n| (id.clone(), n)))
        .collect();
    m.insert("memory".into(), json!(mem));
    m
}

fn err_tag(e: &ModError) -> String {
    match e {
        ModError::Manifest(ManifestError::UnsupportedAbi { found, supported }) => {
            format!("Manifest(UnsupportedAbi({found}>{supported}))")
        }
        ModError::Manifest(ManifestError::UnknownCapability(c)) => format!("Manifest(UnknownCapability({c}))"),
        ModError::Manifest(ManifestError::Json(_)) => "Manifest(Json)".to_string(),
        ModError::Manifest(ManifestError::BadLimits(k)) => format!("Manifest(BadLimits({k}))"),
        ModError::Manifest(other) => format!("Manifest(Other({other}))"),
        ModError::LoadOrder(LoadOrderError::Cycle(_)) => "LoadOrder(Cycle)".to_string(),
        ModError::LoadOrder(LoadOrderError::DuplicateId(id)) => format!("LoadOrder(DuplicateId({id}))"),
        ModError::LoadOrder(LoadOrderError::MissingDependency { mod_id, dependency }) => {
            format!("LoadOrder(MissingDependency({mod_id}->{dependency}))")
        }
        ModError::Wasm(m) if m.contains("too large") => "Wasm(too large)".to_string(),
        ModError::Wasm(_) => "Wasm".to_string(),
        ModError::MissingExport(n) => format!("MissingExport({n})"),
        ModError::AbiMismatch { declared, expected } => format!("AbiMismatch({declared}!={expected})"),
        ModError::StateSchemaMismatch { declared, expected } => {
            format!("StateSchemaMismatch({declared}!={expected})")
        }
        ModError::HookNotDeclared(h) => format!("HookNotDeclared({h})"),
        ModError::UnknownMod(id) => format!("UnknownMod({id})"),
        ModError::AlreadyLoaded(id) => format!("AlreadyLoaded({id})"),
        ModError::DependencyUnsatisfied { mod_id, dependency, required } => {
            format!("DependencyUnsatisfied({mod_id}->{dependency}>={required})")
        }
        ModError::ReplacementIdMismatch { expected, found } => {
            format!("ReplacementIdMismatch({expected}!={found})")
        }
        ModError::InitFailed { mod_id, code } => format!("InitFailed({mod_id}:{code})"),
        ModError::GuestError { code, .. } => format!("GuestError({code})"),
        ModError::Trap { mod_id, .. } => format!("Trap({mod_id})"),
        ModError::FuelExhausted { mod_id } => format!("FuelExhausted({mod_id})"),
        ModError::MemoryLimit { mod_id, .. } => format!("MemoryLimit({mod_id})"),
        ModError::GuestMemory { mod_id, what } => format!("GuestMemory({mod_id}:{what})"),
        ModError::Poisoned(id) => format!("Poisoned({id})"),
        ModError::Unauthorized { action, capability, .. } => {
            format!("Unauthorized({action}:{capability})")
        }
        ModError::Snapshot(SnapshotError::MissingMigration { from, to }) => {
            format!("Snapshot(MissingMigration({from}->{to}))")
        }
        ModError::Snapshot(other) => format!("Snapshot({other})"),
    }
}

fn load_step(rt: &ModRuntime, guest: &'static str, gen: u64, caps: &str, limits: &str) -> Step {
    let mut m = world_base(rt);
    m.insert("status".into(), json!("ok"));
    m.insert("gen".into(), json!(gen));
    step(guest, "load", "-", &[], caps, limits, Value::Object(m))
}

fn load_err_step(rt: &ModRuntime, guest: &'static str, e: &ModError, caps: &str, limits: &str) -> Step {
    let mut m = world_base(rt);
    m.insert("status".into(), json!("err"));
    m.insert("err".into(), json!(err_tag(e)));
    step(guest, "load", "-", &[], caps, limits, Value::Object(m))
}

fn replace_obs(rt: &ModRuntime, guest: &'static str, res: &Result<u64, ModError>, caps: &str, limits: &str) -> Step {
    let mut m = world_base(rt);
    match res {
        Ok(gen) => {
            m.insert("status".into(), json!("ok"));
            m.insert("gen".into(), json!(gen));
        }
        Err(e) => {
            m.insert("status".into(), json!("err"));
            m.insert("err".into(), json!(err_tag(e)));
        }
    }
    step(guest, "replace", "-", &[], caps, limits, Value::Object(m))
}

fn hook_obs(
    rt: &ModRuntime,
    guest: &'static str,
    hook: &'static str,
    input: &[u8],
    caps: &str,
    limits: &str,
    res: Result<HookResult, ModError>,
) -> Step {
    let mut m = world_base(rt);
    match res {
        Ok(r) => {
            m.insert("status".into(), json!("ok"));
            m.insert("output".into(), json!(hex(&r.output)));
            m.insert("commands".into(), json!(r.commands_applied));
            m.insert("fuel_gt0".into(), json!(r.fuel_used > 0));
        }
        Err(e) => {
            m.insert("status".into(), json!("err"));
            m.insert("err".into(), json!(err_tag(&e)));
        }
    }
    step(guest, "hook", hook, input, caps, limits, Value::Object(m))
}

fn hook_step(
    rt: &mut ModRuntime,
    guest: &'static str,
    mod_id: &str,
    hook: &'static str,
    input: &[u8],
    caps: &str,
    limits: &str,
) -> Step {
    let res = rt.call_hook(mod_id, hook, input);
    hook_obs(rt, guest, hook, input, caps, limits, res)
}

fn snap_step(rt: &mut ModRuntime, guest: &'static str, mod_id: &str, caps: &str, limits: &str) -> Step {
    let res = rt.snapshot_mod(mod_id);
    let mut m = Map::new();
    match res {
        Ok(s) => {
            m.insert("status".into(), json!("ok"));
            m.insert("schema".into(), json!(s.state_schema));
            m.insert("gen".into(), json!(s.generation));
            m.insert("len".into(), json!(s.payload.len()));
            if s.payload.len() >= 16 {
                m.insert("counter".into(), json!(le_i64(&s.payload[0..8])));
                m.insert("bonus".into(), json!(le_i64(&s.payload[8..16])));
            }
            if s.payload.len() >= 24 {
                m.insert("handle".into(), json!(le_i64(&s.payload[16..24])));
            }
            let roundtrip = ModSnapshot::decode(&s.encode()).map(|d| d == s).unwrap_or(false);
            m.insert("roundtrip".into(), json!(roundtrip));
        }
        Err(e) => {
            m.insert("status".into(), json!("err"));
            m.insert("err".into(), json!(err_tag(&e)));
        }
    }
    step(guest, "snapshot", "-", &[], caps, limits, Value::Object(m))
}

fn state_step(rt: &ModRuntime, guest: &'static str, op: &'static str, hook: &'static str, caps: &str, limits: &str) -> Step {
    step(guest, op, hook, &[], caps, limits, Value::Object(world_base(rt)))
}

fn unload_obs(rt: &ModRuntime, guest: &'static str, res: &Result<(), ModError>, caps: &str, limits: &str) -> Step {
    let mut m = world_base(rt);
    match res {
        Ok(()) => {
            m.insert("status".into(), json!("ok"));
        }
        Err(e) => {
            m.insert("status".into(), json!("err"));
            m.insert("err".into(), json!(err_tag(e)));
        }
    }
    step(guest, "unload", "-", &[], caps, limits, Value::Object(m))
}

fn load_all_obs(rt: &ModRuntime, guest: &'static str, res: &Result<Vec<String>, ModError>, caps: &str, limits: &str) -> Step {
    let mut m = world_base(rt);
    match res {
        Ok(order) => {
            m.insert("status".into(), json!("ok"));
            m.insert("order".into(), json!(order));
        }
        Err(e) => {
            m.insert("status".into(), json!("err"));
            m.insert("err".into(), json!(err_tag(e)));
        }
    }
    step(guest, "load_all", "-", &[], caps, limits, Value::Object(m))
}

// ---------------------------------------------------------------------------
// manifest / 模板构造（与 e2e.rs 同形）
// ---------------------------------------------------------------------------

fn json_list(items: &[&str]) -> String {
    items
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(",")
}

#[allow(clippy::too_many_arguments)]
fn manifest_raw(
    id: &str,
    version: &str,
    schema: u16,
    caps: &[&str],
    hooks: &[&str],
    deps: &[(&str, &str)],
    fuel: u64,
    mem: usize,
    max_cmds: usize,
) -> String {
    let deps_json = deps
        .iter()
        .map(|(d, v)| format!("{{\"id\":\"{d}\",\"min_version\":\"{v}\"}}"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        concat!(
            "{{",
            "\"id\":\"{id}\",",
            "\"version\":\"{version}\",",
            "\"abi_version\":{abi},",
            "\"state_schema\":{schema},",
            "\"capabilities\":[{caps}],",
            "\"hooks\":[{hooks}],",
            "\"dependencies\":[{deps}],",
            "\"limits\":{{",
            "\"fuel_per_call\":{fuel},",
            "\"memory_bytes\":{mem},",
            "\"max_commands_per_flush\":{max_cmds}",
            "}}",
            "}}"
        ),
        id = id,
        version = version,
        abi = ABI_VERSION,
        schema = schema,
        caps = json_list(caps),
        hooks = json_list(hooks),
        deps = deps_json,
        fuel = fuel,
        mem = mem,
        max_cmds = max_cmds,
    )
}

fn hello_manifest(id: &str, schema: u16) -> String {
    manifest_raw(
        id,
        "1.0.0",
        schema,
        ALL_CAPS,
        HELLO_HOOKS,
        &[],
        DEFAULT_FUEL,
        DEFAULT_MEM,
        DEFAULT_MAX_CMDS,
    )
}

fn hello_manifest_versioned(id: &str, version: &str, deps: &[(&str, &str)]) -> String {
    manifest_raw(
        id,
        version,
        1,
        ALL_CAPS,
        HELLO_HOOKS,
        deps,
        DEFAULT_FUEL,
        DEFAULT_MEM,
        DEFAULT_MAX_CMDS,
    )
}

fn hello_manifest_caps(id: &str, schema: u16, caps: &[&str]) -> String {
    manifest_raw(
        id,
        "1.0.0",
        schema,
        caps,
        HELLO_HOOKS,
        &[],
        DEFAULT_FUEL,
        DEFAULT_MEM,
        DEFAULT_MAX_CMDS,
    )
}

fn hello_manifest_fuel(id: &str, fuel: u64) -> String {
    manifest_raw(
        id,
        "1.0.0",
        1,
        ALL_CAPS,
        HELLO_HOOKS,
        &[],
        fuel,
        DEFAULT_MEM,
        DEFAULT_MAX_CMDS,
    )
}

fn hello_manifest_mem(id: &str, mem: usize) -> String {
    manifest_raw(
        id,
        "1.0.0",
        1,
        ALL_CAPS,
        HELLO_HOOKS,
        &[],
        DEFAULT_FUEL,
        mem,
        DEFAULT_MAX_CMDS,
    )
}

fn probe_manifest(id: &str, caps: &[&str], max_cmds: usize) -> String {
    manifest_raw(
        id,
        "1.0.0",
        1,
        caps,
        PROBE_HOOKS,
        &[],
        DEFAULT_FUEL,
        DEFAULT_MEM,
        max_cmds,
    )
}

// ---------------------------------------------------------------------------
// 场景 1..11 —— 与 crates/rusera-mod-wasm/tests/e2e.rs 的 11 个金标行为一一对应
// ---------------------------------------------------------------------------

fn case_full_chain(w: &Wasm) -> Vec<Step> {
    let mut rt = ModRuntime::new();
    rt.world().borrow_mut().set_var("affection", 10);
    let mut out = Vec::new();
    let gen = rt.load_mod(&hello_manifest("hello.guest", 1), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen, CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "greet", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "counter", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(snap_step(&mut rt, "hello_guest.wasm", "hello.guest", CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "greet", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out
}

fn case_hot_replace_migration(w: &Wasm) -> Vec<Step> {
    let mut migrator = SnapshotMigrator::new();
    migrator
        .register(1, 2, |payload| {
            if payload.len() != 24 {
                return Err(format!("unexpected v1 payload len {}", payload.len()));
            }
            let mut out = payload.to_vec();
            let bonus = le_i64(&out[8..16]);
            out[8..16].copy_from_slice(&(bonus * 2).to_le_bytes());
            Ok(out)
        })
        .unwrap();
    let mut rt = ModRuntime::with_migrator(migrator);
    rt.world().borrow_mut().set_var("affection", 10);
    let mut out = Vec::new();
    let gen1 = rt.load_mod(&hello_manifest("hello.guest", 1), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen1, CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "greet", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(snap_step(&mut rt, "hello_guest.wasm", "hello.guest", CAPS_ALL_S, LIM_DEFAULT_S));
    let res = rt.replace_mod("hello.guest", &hello_manifest("hello.guest", 2), &w.hello_v2);
    out.push(replace_obs(&rt, "hello_guest_v2.wasm", &res, CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(snap_step(&mut rt, "hello_guest_v2.wasm", "hello.guest", CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest_v2.wasm", "hello.guest", "greet", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest_v2.wasm", "hello.guest", "reset_handle", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest_v2.wasm", "hello.guest", "counter", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest_v2.wasm", "hello.guest", "greet", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out
}

fn case_hot_replace_failure(w: &Wasm) -> Vec<Step> {
    let mut out = Vec::new();
    // (a) 缺迁移步
    let mut rt = ModRuntime::new();
    rt.world().borrow_mut().set_var("affection", 10);
    let gen1 = rt.load_mod(&hello_manifest("hello.guest", 1), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen1, CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    let e = rt.replace_mod("hello.guest", &hello_manifest("hello.guest", 2), &w.hello_v2).unwrap_err();
    out.push(replace_obs(&rt, "hello_guest_v2.wasm", &Err(e), CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(snap_step(&mut rt, "hello_guest.wasm", "hello.guest", CAPS_ALL_S, LIM_DEFAULT_S));
    // (b) id 不一致
    let e = rt.replace_mod("other.id", &hello_manifest("hello.guest", 1), &w.hello).unwrap_err();
    out.push(replace_obs(&rt, "hello_guest.wasm", &Err(e), CAPS_ALL_S, LIM_DEFAULT_S));
    // (c) 未知 mod
    let e = rt.replace_mod("ghost", &hello_manifest("ghost", 1), &w.hello).unwrap_err();
    out.push(replace_obs(&rt, "hello_guest.wasm", &Err(e), CAPS_ALL_S, LIM_DEFAULT_S));
    // (d) 坏 wasm / 缺导出
    let e = rt.replace_mod("hello.guest", &hello_manifest("hello.guest", 1), b"not wasm").unwrap_err();
    out.push(replace_obs(&rt, "-", &Err(e), CAPS_ALL_S, LIM_DEFAULT_S));
    let minimal = [0u8, 97, 115, 109, 1, 0, 0, 0];
    let e = rt.replace_mod("hello.guest", &hello_manifest("hello.guest", 1), &minimal).unwrap_err();
    out.push(replace_obs(&rt, "-", &Err(e), CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    // (e) 迁移成功但 schema 不一致：拒载，旧实例保留
    let mut migrator = SnapshotMigrator::new();
    migrator.register(1, 2, |p| Ok(p.to_vec())).unwrap();
    let mut rt2 = ModRuntime::with_migrator(migrator);
    let gen2 = rt2.load_mod(&hello_manifest("hello.guest", 1), &w.hello).unwrap();
    out.push(load_step(&rt2, "hello_guest.wasm", gen2, CAPS_ALL_S, LIM_DEFAULT_S));
    let e = rt2.replace_mod("hello.guest", &hello_manifest("hello.guest", 2), &w.hello).unwrap_err();
    out.push(replace_obs(&rt2, "hello_guest.wasm", &Err(e), CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt2, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(snap_step(&mut rt2, "hello_guest.wasm", "hello.guest", CAPS_ALL_S, LIM_DEFAULT_S));
    // (f) 迁移产出 25 字节 payload：guest restore 拒收，原子失败
    let mut migrator = SnapshotMigrator::new();
    migrator
        .register(1, 2, |p| {
            let mut out = p.to_vec();
            out.push(0);
            Ok(out)
        })
        .unwrap();
    let mut rt3 = ModRuntime::with_migrator(migrator);
    let gen3 = rt3.load_mod(&hello_manifest("hello.guest", 1), &w.hello).unwrap();
    out.push(load_step(&rt3, "hello_guest.wasm", gen3, CAPS_ALL_S, LIM_DEFAULT_S));
    let e = rt3.replace_mod("hello.guest", &hello_manifest("hello.guest", 2), &w.hello_v2).unwrap_err();
    out.push(replace_obs(&rt3, "hello_guest_v2.wasm", &Err(e), CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt3, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out
}

fn case_fuel_exhaustion(w: &Wasm) -> Vec<Step> {
    let mut rt = ModRuntime::new();
    let fuel = 150_000u64;
    let lim = format!("fuel={fuel},mem={DEFAULT_MEM},cmds={DEFAULT_MAX_CMDS}");
    let m = hello_manifest_fuel("hello.guest", fuel);
    let mut out = Vec::new();
    let gen = rt.load_mod(&m, &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen, CAPS_ALL_S, &lim));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, &lim));
    let gen_o = rt.load_mod(&hello_manifest("other.guest", 1), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen_o, CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "loop", &[], CAPS_ALL_S, &lim));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, &lim));
    out.push(snap_step(&mut rt, "hello_guest.wasm", "hello.guest", CAPS_ALL_S, &lim));
    let e = rt.replace_mod("hello.guest", &hello_manifest("hello.guest", 1), &w.hello).unwrap_err();
    out.push(replace_obs(&rt, "hello_guest.wasm", &Err(e), CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "other.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    rt.unload_mod("hello.guest").unwrap();
    let gen_new = rt.load_mod(&m, &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen_new, CAPS_ALL_S, &lim));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, &lim));
    out.push(snap_step(&mut rt, "hello_guest.wasm", "hello.guest", CAPS_ALL_S, &lim));
    out
}

fn case_memory_quota(w: &Wasm) -> Vec<Step> {
    let mem = 4 * 1024 * 1024;
    let lim = format!("fuel={DEFAULT_FUEL},mem={mem},cmds={DEFAULT_MAX_CMDS}");
    let mut out = Vec::new();
    let mut rt = ModRuntime::new();
    let gen = rt.load_mod(&hello_manifest_mem("hello.guest", mem), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen, CAPS_ALL_S, &lim));
    let gen_o = rt.load_mod(&hello_manifest("other.guest", 1), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen_o, CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "hog", &[], CAPS_ALL_S, &lim));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "counter", &[], CAPS_ALL_S, &lim));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "other.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    // 配额小于模块最低内存需求：装载即拒
    let small = 64 * 1024;
    let lim_small = format!("fuel={DEFAULT_FUEL},mem={small},cmds={DEFAULT_MAX_CMDS}");
    let mut rt2 = ModRuntime::new();
    let e = rt2.load_mod(&hello_manifest_mem("hello.guest", small), &w.hello).unwrap_err();
    out.push(load_err_step(&rt2, "hello_guest.wasm", &e, CAPS_ALL_S, &lim_small));
    out.push(state_step(&rt2, "hello_guest.wasm", "state", "-", CAPS_ALL_S, &lim_small));
    out
}

fn case_capability_whitelist(w: &Wasm) -> Vec<Step> {
    let mut out = Vec::new();
    // (A) 缺 var.write：rogue 的 set_var 被拒 → GuestError(1)；审计 cmd.var.write / var.write
    let caps_no_write = [CAP_LOG, CAP_CONSOLE_WRITE, CAP_VAR_READ, CAP_SCHEDULE, CAP_NOTIFY, CAP_HANDLE_VAR];
    let cs = caps_str(&caps_no_write);
    let mut rt = ModRuntime::new();
    let gen = rt.load_mod(&hello_manifest_caps("hello.guest", 1, &caps_no_write), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen, &cs, LIM_DEFAULT_S));
    rt.world().borrow_mut().set_var("affection", 10);
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "rogue", &[], &cs, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], &cs, LIM_DEFAULT_S));
    out.push(snap_step(&mut rt, "hello_guest.wasm", "hello.guest", &cs, LIM_DEFAULT_S));
    // (B) 批原子性：缺 schedule → 整批拒绝
    let caps_no_sched = [CAP_LOG, CAP_CONSOLE_WRITE, CAP_VAR_READ, CAP_VAR_WRITE, CAP_HANDLE_VAR];
    let cs = caps_str(&caps_no_sched);
    let mut rt = ModRuntime::new();
    let gen = rt.load_mod(&hello_manifest_caps("hello.guest", 1, &caps_no_sched), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen, &cs, LIM_DEFAULT_S));
    rt.world().borrow_mut().set_var("affection", 10);
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "greet", &[], &cs, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "counter", &[], &cs, LIM_DEFAULT_S));
    // (C) 缺 notify：ping 失败，审计 cmd.notify / notify
    let caps_no_notify = [CAP_LOG, CAP_CONSOLE_WRITE, CAP_VAR_READ, CAP_VAR_WRITE, CAP_SCHEDULE, CAP_HANDLE_VAR];
    let cs = caps_str(&caps_no_notify);
    let mut rt = ModRuntime::new();
    let gen = rt.load_mod(&hello_manifest_caps("hello.guest", 1, &caps_no_notify), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen, &cs, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], &cs, LIM_DEFAULT_S));
    // (D) 缺 handle.var：greet 的句柄打开被拒，审计 handle.open / handle.var
    let caps_no_handle = [CAP_LOG, CAP_CONSOLE_WRITE, CAP_VAR_READ, CAP_VAR_WRITE, CAP_SCHEDULE, CAP_NOTIFY];
    let cs = caps_str(&caps_no_handle);
    let mut rt = ModRuntime::new();
    let gen = rt.load_mod(&hello_manifest_caps("hello.guest", 1, &caps_no_handle), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen, &cs, LIM_DEFAULT_S));
    rt.world().borrow_mut().set_var("affection", 10);
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "greet", &[], &cs, LIM_DEFAULT_S));
    // (E) 有 handle.var 但缺 var.read：开句柄成功，var_get 被拒，审计 handle.call / var.read
    let caps_no_read = [CAP_LOG, CAP_CONSOLE_WRITE, CAP_VAR_WRITE, CAP_SCHEDULE, CAP_NOTIFY, CAP_HANDLE_VAR];
    let cs = caps_str(&caps_no_read);
    let mut rt = ModRuntime::new();
    let gen = rt.load_mod(&hello_manifest_caps("hello.guest", 1, &caps_no_read), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen, &cs, LIM_DEFAULT_S));
    rt.world().borrow_mut().set_var("affection", 10);
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "greet", &[], &cs, LIM_DEFAULT_S));
    // (F) 未声明 Hook / 未知 mod / guest 业务错（不毒化）
    let mut rt = ModRuntime::new();
    let gen = rt.load_mod(&hello_manifest("hello.guest", 1), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen, CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "not_declared", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "ghost", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "bogus", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out
}

fn case_trap_and_reload(w: &Wasm) -> Vec<Step> {
    let mut rt = ModRuntime::new();
    let mut out = Vec::new();
    let gen = rt.load_mod(&hello_manifest("hello.guest", 1), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen, CAPS_ALL_S, LIM_DEFAULT_S));
    let gen_o = rt.load_mod(&hello_manifest("other.guest", 1), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen_o, CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "trap", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(snap_step(&mut rt, "hello_guest.wasm", "hello.guest", CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "other.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    let e = rt.load_mod(&hello_manifest("hello.guest", 1), &w.hello).unwrap_err();
    out.push(load_err_step(&rt, "hello_guest.wasm", &e, CAPS_ALL_S, LIM_DEFAULT_S));
    let res = rt.unload_mod("hello.guest");
    out.push(unload_obs(&rt, "hello_guest.wasm", &res, CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    let gen2 = rt.load_mod(&hello_manifest("hello.guest", 1), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen2, CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    let res = rt.unload_mod("ghost");
    out.push(unload_obs(&rt, "-", &res, CAPS_ALL_S, LIM_DEFAULT_S));
    out
}

fn case_dependencies_load_order(w: &Wasm) -> Vec<Step> {
    let lib = hello_manifest_versioned("trait.lib", "1.2.0", &[]);
    let app = hello_manifest_versioned("story.app", "0.1.0", &[("trait.lib", "1.0.0")]);
    let mut out = Vec::new();
    // 依赖先于依赖者（输入数组 app 在前）
    let mut rt = ModRuntime::new();
    let res = rt.load_all(&[(app.clone(), w.hello.clone()), (lib.clone(), w.hello.clone())]);
    out.push(load_all_obs(&rt, "hello_guest.wasm", &res, CAPS_ALL_S, LIM_DEFAULT_S));
    // 版本不满足：整批预校验失败，一个都不装载
    let app_need2 = hello_manifest_versioned("story.app", "0.1.0", &[("trait.lib", "2.0.0")]);
    let mut rt2 = ModRuntime::new();
    let res = rt2.load_all(&[(app_need2.clone(), w.hello.clone()), (lib.clone(), w.hello.clone())]);
    out.push(load_all_obs(&rt2, "hello_guest.wasm", &res, CAPS_ALL_S, LIM_DEFAULT_S));
    // 单装缺依赖
    let mut rt3 = ModRuntime::new();
    let e = rt3.load_mod(&app, &w.hello).unwrap_err();
    out.push(load_err_step(&rt3, "hello_guest.wasm", &e, CAPS_ALL_S, LIM_DEFAULT_S));
    let g_lib = rt3.load_mod(&lib, &w.hello).unwrap();
    out.push(load_step(&rt3, "hello_guest.wasm", g_lib, CAPS_ALL_S, LIM_DEFAULT_S));
    let g_app = rt3.load_mod(&app, &w.hello).unwrap();
    out.push(load_step(&rt3, "hello_guest.wasm", g_app, CAPS_ALL_S, LIM_DEFAULT_S));
    // 环 / 重复 id / 拼图缺一块
    let a = hello_manifest_versioned("a.mod", "0.1.0", &[("b.mod", "0.1.0")]);
    let b = hello_manifest_versioned("b.mod", "0.1.0", &[("a.mod", "0.1.0")]);
    let mut rt4 = ModRuntime::new();
    let res = rt4.load_all(&[(a.clone(), w.hello.clone()), (b.clone(), w.hello.clone())]);
    out.push(load_all_obs(&rt4, "hello_guest.wasm", &res, CAPS_ALL_S, LIM_DEFAULT_S));
    let res = rt4.load_all(&[(a.clone(), w.hello.clone()), (a.clone(), w.hello.clone())]);
    out.push(load_all_obs(&rt4, "hello_guest.wasm", &res, CAPS_ALL_S, LIM_DEFAULT_S));
    let res = rt4.load_all(&[(a, w.hello.clone())]);
    out.push(load_all_obs(&rt4, "hello_guest.wasm", &res, CAPS_ALL_S, LIM_DEFAULT_S));
    out
}

fn case_abi_schema_validation(w: &Wasm) -> Vec<Step> {
    let mut out = Vec::new();
    let mut rt = ModRuntime::new();
    // manifest abi_version 不支持
    let m = hello_manifest("hello.guest", 1).replace("\"abi_version\":1", "\"abi_version\":2");
    let e = rt.load_mod(&m, &w.hello).unwrap_err();
    out.push(load_err_step(&rt, "hello_guest.wasm", &e, "-", LIM_DEFAULT_S));
    // 未知能力
    let m = hello_manifest("hello.guest", 1).replace("\"capabilities\":[", "\"capabilities\":[\"root.shell\",");
    let e = rt.load_mod(&m, &w.hello).unwrap_err();
    out.push(load_err_step(&rt, "hello_guest.wasm", &e, "-", LIM_DEFAULT_S));
    // 未知字段（deny_unknown_fields）
    let m = hello_manifest("hello.guest", 1).replace("\"hooks\":[", "\"evil\":true,\"hooks\":[");
    let e = rt.load_mod(&m, &w.hello).unwrap_err();
    out.push(load_err_step(&rt, "hello_guest.wasm", &e, "-", LIM_DEFAULT_S));
    // 非法 limits
    let m = hello_manifest("hello.guest", 1).replace("\"fuel_per_call\":2000000", "\"fuel_per_call\":0");
    let e = rt.load_mod(&m, &w.hello).unwrap_err();
    out.push(load_err_step(&rt, "hello_guest.wasm", &e, "-", LIM_DEFAULT_S));
    let m = hello_manifest("hello.guest", 1).replace("\"memory_bytes\":4194304", "\"memory_bytes\":1024");
    let e = rt.load_mod(&m, &w.hello).unwrap_err();
    out.push(load_err_step(&rt, "hello_guest.wasm", &e, "-", LIM_DEFAULT_S));
    let m = hello_manifest("hello.guest", 1).replace("\"max_commands_per_flush\":64", "\"max_commands_per_flush\":0");
    let e = rt.load_mod(&m, &w.hello).unwrap_err();
    out.push(load_err_step(&rt, "hello_guest.wasm", &e, "-", LIM_DEFAULT_S));
    // manifest schema=2 与 guest 导出 schema=1 不一致
    let e = rt.load_mod(&hello_manifest("hello.guest", 2), &w.hello).unwrap_err();
    out.push(load_err_step(&rt, "hello_guest.wasm", &e, CAPS_ALL_S, LIM_DEFAULT_S));
    // 坏 wasm
    let e = rt.load_mod(&hello_manifest("hello.guest", 1), b"not a wasm module").unwrap_err();
    out.push(load_err_step(&rt, "-", &e, CAPS_ALL_S, LIM_DEFAULT_S));
    // 合法但缺导出的最小 wasm
    let e = rt.load_mod(&hello_manifest("hello.guest", 1), &[0, 97, 115, 109, 1, 0, 0, 0]).unwrap_err();
    out.push(load_err_step(&rt, "-", &e, CAPS_ALL_S, LIM_DEFAULT_S));
    // 过大模块（> 32MiB）在编译前即拒
    let big = vec![0u8; 32 * 1024 * 1024 + 1];
    let e = rt.load_mod(&hello_manifest("hello.guest", 1), &big).unwrap_err();
    out.push(load_err_step(&rt, "-", &e, CAPS_ALL_S, LIM_DEFAULT_S));
    out.push(state_step(&rt, "-", "state", "-", CAPS_ALL_S, LIM_DEFAULT_S));
    out
}

fn case_handle_isolation(w: &Wasm) -> Vec<Step> {
    let lim_probe = format!("fuel={DEFAULT_FUEL},mem={DEFAULT_MEM},cmds=4");
    let mut rt = ModRuntime::new();
    let mut out = Vec::new();
    rt.world().borrow_mut().set_var("affection", 10);
    let gen = rt.load_mod(&hello_manifest("hello.guest", 1), &w.hello).unwrap();
    out.push(load_step(&rt, "hello_guest.wasm", gen, CAPS_ALL_S, LIM_DEFAULT_S));
    let gen_p = rt.load_mod(&probe_manifest("probe.guest", ALL_CAPS, 4), &w.probe).unwrap();
    out.push(load_step(&rt, "probe_guest.wasm", gen_p, CAPS_ALL_S, &lim_probe));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "greet", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    let handle_hello = *rt.world_borrow().handles().keys().next().unwrap();
    // probe 拿 hello 的句柄 → invalid handle → code 2
    out.push(hook_step(&mut rt, "probe_guest.wasm", "probe.guest", "raw_get", &handle_hello.to_le_bytes(), CAPS_ALL_S, &lim_probe));
    // probe 自己 open affection → 新句柄 id
    let res = rt.call_hook("probe.guest", "open", b"affection");
    let probe_handle = res.as_ref().map(|r| le_u64(&r.output)).unwrap_or(0);
    out.push(hook_obs(&rt, "probe_guest.wasm", "open", b"affection", CAPS_ALL_S, &lim_probe, res));
    // raw_get 自己句柄 → 11
    out.push(hook_step(&mut rt, "probe_guest.wasm", "probe.guest", "raw_get", &probe_handle.to_le_bytes(), CAPS_ALL_S, &lim_probe));
    // raw_set 77（直接 host_handle_call，不走命令缓冲）
    let mut input = Vec::new();
    input.extend_from_slice(&probe_handle.to_le_bytes());
    input.extend_from_slice(&77i64.to_le_bytes());
    out.push(hook_step(&mut rt, "probe_guest.wasm", "probe.guest", "raw_set", &input, CAPS_ALL_S, &lim_probe));
    // 跨 mod 仍是 invalid
    out.push(hook_step(&mut rt, "probe_guest.wasm", "probe.guest", "raw_get", &handle_hello.to_le_bytes(), CAPS_ALL_S, &lim_probe));
    // open 不存在的变量 → not found → code 5
    out.push(hook_step(&mut rt, "probe_guest.wasm", "probe.guest", "open", b"no.such.var", CAPS_ALL_S, &lim_probe));
    // 未知 op=99 → bad args → code 4
    out.push(hook_step(&mut rt, "probe_guest.wasm", "probe.guest", "bad_op", &probe_handle.to_le_bytes(), CAPS_ALL_S, &lim_probe));
    // 越界内存访问 → trap，probe 毒化，hello 仍可用
    out.push(hook_step(&mut rt, "probe_guest.wasm", "probe.guest", "oob", &[], CAPS_ALL_S, &lim_probe));
    out.push(hook_step(&mut rt, "probe_guest.wasm", "probe.guest", "open", b"affection", CAPS_ALL_S, &lim_probe));
    out.push(hook_step(&mut rt, "hello_guest.wasm", "hello.guest", "ping", &[], CAPS_ALL_S, LIM_DEFAULT_S));
    out
}

fn case_raw_command_wire(w: &Wasm) -> Vec<Step> {
    let lim2 = format!("fuel={DEFAULT_FUEL},mem={DEFAULT_MEM},cmds=2");
    let lim16 = format!("fuel={DEFAULT_FUEL},mem={DEFAULT_MEM},cmds=16");
    let mut out = Vec::new();
    let mut rt = ModRuntime::new();
    let gen = rt.load_mod(&probe_manifest("probe.guest", ALL_CAPS, 2), &w.probe).unwrap();
    out.push(load_step(&rt, "probe_guest.wasm", gen, CAPS_ALL_S, &lim2));
    rt.world().borrow_mut().set_var("affection", 1);
    // 合法 2 条 → 全批应用
    let cmds = vec![
        Command::WriteConsole("via-wire".into()),
        Command::SetVar { name: "affection".into(), value: 42 },
    ];
    let bytes = encode_commands(&cmds);
    out.push(hook_step(&mut rt, "probe_guest.wasm", "probe.guest", "emit", &bytes, CAPS_ALL_S, &lim2));
    // 超上限（3 条 > 2）→ too many commands → code 6
    let bytes3 = encode_commands(&[
        Command::WriteConsole("a".into()),
        Command::WriteConsole("b".into()),
        Command::WriteConsole("c".into()),
    ]);
    out.push(hook_step(&mut rt, "probe_guest.wasm", "probe.guest", "emit", &bytes3, CAPS_ALL_S, &lim2));
    // 未知 tag → bad args → code 4
    out.push(hook_step(&mut rt, "probe_guest.wasm", "probe.guest", "emit", &[1, 0, 0, 0, 0xFF], CAPS_ALL_S, &lim2));
    // 缺 notify 能力：整批拒绝 + 审计，且不部分落盘
    let caps_no_notify = [CAP_LOG, CAP_CONSOLE_WRITE, CAP_VAR_READ, CAP_VAR_WRITE, CAP_SCHEDULE, CAP_HANDLE_VAR];
    let cs = caps_str(&caps_no_notify);
    let mut rt2 = ModRuntime::new();
    let gen2 = rt2.load_mod(&probe_manifest("probe.guest", &caps_no_notify, 16), &w.probe).unwrap();
    out.push(load_step(&rt2, "probe_guest.wasm", gen2, &cs, &lim16));
    rt2.world().borrow_mut().set_var("affection", 5);
    let bytes = encode_commands(&[
        Command::SetVar { name: "affection".into(), value: 500 },
        Command::Notify { channel: "probe.n".into(), payload: b"x".to_vec() },
    ]);
    out.push(hook_step(&mut rt2, "probe_guest.wasm", "probe.guest", "emit", &bytes, &cs, &lim16));
    out.push(hook_step(&mut rt2, "probe_guest.wasm", "probe.guest", "open", b"affection", &cs, &lim16));
    out
}

fn run_case(case: &str, w: &Wasm) -> Option<Vec<Step>> {
    Some(match case {
        "e2e_full_chain" => case_full_chain(w),
        "e2e_hot_replace_migration" => case_hot_replace_migration(w),
        "e2e_hot_replace_failure" => case_hot_replace_failure(w),
        "e2e_fuel_exhaustion" => case_fuel_exhaustion(w),
        "e2e_memory_quota" => case_memory_quota(w),
        "e2e_capability_whitelist" => case_capability_whitelist(w),
        "e2e_trap_and_reload" => case_trap_and_reload(w),
        "e2e_dependencies_load_order" => case_dependencies_load_order(w),
        "e2e_abi_schema_validation" => case_abi_schema_validation(w),
        "e2e_handle_isolation" => case_handle_isolation(w),
        "e2e_raw_command_wire" => case_raw_command_wire(w),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// manifest 读写
// ---------------------------------------------------------------------------

const HEADER: &str = "case_id\tstep\tguest\twasm_sha256\tabi\top\thook\tinput_hex\tcaps\tlimits\texpect\tnote";

fn parse_manifest(text: &str) -> Result<Vec<Row>, String> {
    let mut rows = Vec::new();
    let mut header_seen = false;
    for (lineno, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if !header_seen {
            if line == HEADER {
                header_seen = true;
                continue;
            }
            return Err(format!("manifest line {}: header mismatch", lineno + 1));
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 12 {
            return Err(format!("manifest line {}: expected 12 columns, got {}", lineno + 1, cols.len()));
        }
        let expect: Value = serde_json::from_str(cols[10])
            .map_err(|e| format!("manifest line {}: expect JSON: {e}", lineno + 1))?;
        rows.push(Row {
            case_id: cols[0].to_string(),
            step: cols[1].parse().map_err(|e| format!("manifest line {}: step: {e}", lineno + 1))?,
            guest: cols[2].to_string(),
            wasm_sha256: cols[3].to_string(),
            abi: cols[4].parse().map_err(|e| format!("manifest line {}: abi: {e}", lineno + 1))?,
            op: cols[5].to_string(),
            hook: cols[6].to_string(),
            input_hex: cols[7].to_string(),
            caps: cols[8].to_string(),
            limits: cols[9].to_string(),
            expect,
            _note: cols[11].to_string(),
        });
    }
    if !header_seen {
        return Err("manifest header missing".to_string());
    }
    Ok(rows)
}

fn emit(wasm: &Wasm) -> String {
    let mut sha: BTreeMap<&'static str, String> = BTreeMap::new();
    sha.insert("hello_guest.wasm", sha256_hex(&wasm.hello));
    sha.insert("hello_guest_v2.wasm", sha256_hex(&wasm.hello_v2));
    sha.insert("probe_guest.wasm", sha256_hex(&wasm.probe));
    let mut out = String::new();
    out.push_str(HEADER);
    out.push('\n');
    for case in ALL_CASES {
        let steps = run_case(case, wasm).expect("case registered");
        for (i, st) in steps.iter().enumerate() {
            let sha_col: String = if st.guest == "-" {
                "-".to_string()
            } else {
                sha.get(st.guest).cloned().unwrap_or_else(|| "<unknown>".to_string())
            };
            let cols = [
                (*case).to_string(),
                (i + 1).to_string(),
                st.guest.to_string(),
                sha_col.to_string(),
                ABI_VERSION.to_string(),
                st.op.to_string(),
                st.hook.to_string(),
                hex(&st.input),
                st.caps.clone(),
                st.limits.clone(),
                serde_json::to_string(&st.obs).expect("obs serializes"),
                case_source(case).to_string(),
            ];
            out.push_str(&cols.join("\t"));
            out.push('\n');
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 比对
// ---------------------------------------------------------------------------

fn json_subset(expected: &Value, actual: &Value) -> Result<(), String> {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            for (k, ev) in e {
                let Some(av) = a.get(k) else {
                    return Err(format!("missing key {k:?} in observed {actual}"));
                };
                if let Err(err) = json_subset(ev, av) {
                    return Err(format!("{k}: {err}"));
                }
            }
            Ok(())
        }
        (Value::Array(e), Value::Array(a)) => {
            if e.len() != a.len() {
                return Err(format!("array length expected {} got {} (expected={expected}, actual={actual})", e.len(), a.len()));
            }
            for (i, (ev, av)) in e.iter().zip(a.iter()).enumerate() {
                json_subset(ev, av).map_err(|err| format!("[{i}]: {err}"))?;
            }
            Ok(())
        }
        _ => {
            if expected == actual {
                Ok(())
            } else {
                Err(format!("expected {expected}, observed {actual}"))
            }
        }
    }
}

fn check_row(row: &Row, st: &Step, wasm: &Wasm) -> Result<(), String> {
    if row.abi != ABI_VERSION {
        return Err(format!("manifest abi {} != runtime ABI_VERSION {}", row.abi, ABI_VERSION));
    }
    if row.guest != st.guest {
        return Err(format!("guest column {:?} != scenario {:?}", row.guest, st.guest));
    }
    if row.op != st.op || row.hook != st.hook {
        return Err(format!("op/hook {}/{} != scenario {}/{}", row.op, row.hook, st.op, st.hook));
    }
    if row.input_hex != hex(&st.input) {
        return Err(format!("input_hex column {:?} != scenario {:?}", row.input_hex, hex(&st.input)));
    }
    if row.caps != st.caps || row.limits != st.limits {
        return Err(format!("caps/limits column mismatch: {}/{} vs {}/{}", row.caps, row.limits, st.caps, st.limits));
    }
    if row.guest == "-" {
        if row.wasm_sha256 != "-" {
            return Err(format!("guest '-' but wasm_sha256 is {:?}", row.wasm_sha256));
        }
    } else {
        let bytes = wasm
            .get(&row.guest)
            .ok_or_else(|| format!("unknown guest fixture {:?}", row.guest))?;
        let actual_sha = sha256_hex(bytes);
        if row.wasm_sha256 != actual_sha {
            return Err(format!(
                "wasm sha256 mismatch for {}: manifest {} actual {}",
                row.guest, row.wasm_sha256, actual_sha
            ));
        }
    }
    json_subset(&row.expect, &st.obs).map_err(|e| format!("expect mismatch: {e}"))
}

fn verify(rows: &[Row], wasm: &Wasm) -> (usize, usize, usize) {
    let mut cases: Vec<(String, Vec<Row>)> = Vec::new();
    for r in rows {
        if let Some((_, v)) = cases.iter_mut().find(|(c, _)| *c == r.case_id) {
            v.push(r.clone());
        } else {
            cases.push((r.case_id.clone(), vec![r.clone()]));
        }
    }
    let mut total = 0usize;
    let mut pass = 0usize;
    let mut fail = 0usize;
    for case in ALL_CASES {
        if !cases.iter().any(|(c, _)| c == case) {
            fail += 1;
            total += 1;
            println!("FAIL {case}: case missing from manifest");
        }
    }
    for (case, rows) in &cases {
        total += rows.len();
        let Some(steps) = run_case(case, wasm) else {
            println!("FAIL {case}: unknown case id in manifest ({} rows)", rows.len());
            fail += rows.len();
            continue;
        };
        if steps.len() != rows.len() {
            println!(
                "FAIL {case}: manifest has {} steps, scenario produced {} (manifest drift; re-emit after review)",
                rows.len(),
                steps.len()
            );
            fail += rows.len();
            continue;
        }
        for (i, (row, st)) in rows.iter().zip(steps.iter()).enumerate() {
            if row.step != i + 1 {
                fail += 1;
                println!("FAIL {case}/{}: step column {} out of order", i + 1, row.step);
                continue;
            }
            match check_row(row, st, wasm) {
                Ok(()) => {
                    pass += 1;
                    println!("PASS {case}/{} {} {}", row.step, row.op, row.hook);
                }
                Err(err) => {
                    fail += 1;
                    println!("FAIL {case}/{} {} {}: {err}", row.step, row.op, row.hook);
                }
            }
        }
    }
    (total, pass, fail)
}

// ---------------------------------------------------------------------------
// sha256（自包含，不引外部 crate）
// ---------------------------------------------------------------------------

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut manifest: Option<PathBuf> = None;
    let mut wasm_dir: Option<PathBuf> = None;
    let mut do_emit = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--emit" => do_emit = true,
            "--wasm-dir" => {
                wasm_dir = it.next().map(PathBuf::from);
                if wasm_dir.is_none() {
                    eprintln!("mod-vectors: --wasm-dir needs a value");
                    return ExitCode::from(2);
                }
            }
            other if other.starts_with("--") => {
                eprintln!("mod-vectors: unknown option {other}");
                return ExitCode::from(2);
            }
            other => manifest = Some(PathBuf::from(other)),
        }
    }
    let default_manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("fixtures")
        .join("kernel-vectors")
        .join("mod")
        .join("manifest.tsv");
    let manifest = manifest.unwrap_or(default_manifest);
    let wasm_dir = wasm_dir.unwrap_or_else(|| manifest.parent().unwrap_or(Path::new(".")).join("wasm"));
    let wasm = match Wasm::load(&wasm_dir) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("BLOCKED: {e} (mod-vectors wasm-dir={})", wasm_dir.display());
            return ExitCode::from(3);
        }
    };

    if do_emit {
        print!("{}", emit(&wasm));
        return ExitCode::SUCCESS;
    }

    let text = match std::fs::read_to_string(&manifest) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("BLOCKED: manifest unreadable: {}: {e}", manifest.display());
            return ExitCode::from(3);
        }
    };
    let rows = match parse_manifest(&text) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("BLOCKED: manifest invalid: {e}");
            return ExitCode::from(3);
        }
    };
    let (total, pass, fail) = verify(&rows, &wasm);
    println!("[mod-vectors] total={total} pass={pass} fail={fail}");
    if fail > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
