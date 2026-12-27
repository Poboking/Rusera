//! M5b 端到端测试：真实 Rust guest（wasm32-unknown-unknown 编译）在 wasmi 上走全链。
//!
//! 夹具：
//! - `fixtures/hello_guest.wasm`：SDK 示例 guest，state schema 1；
//! - `fixtures/hello_guest_v2.wasm`：同一 guest 加 `state-v2` feature，state schema 2；
//! - `fixtures/probe_guest.wasm`：句柄/原始 wire 自检 guest。
//!
//! 构建命令见 `rusera-mod-sdk/guests/README.md`（本文件只消费预编译产物）。
//!
//! 覆盖语义：加载 → Hook → Handle + CommandBuffer 写 → 快照 → 热替换/语义迁移；
//! fuel 耗尽、内存配额、trap 隔离、能力白名单与越权审计、依赖/加载顺序、ABI/schema 校验、
//! 跨 mod 句柄隔离、裸 wire 校验。

use rusera_mod_sdk::abi::{
    ABI_VERSION, CAP_CONSOLE_WRITE, CAP_HANDLE_VAR, CAP_LOG, CAP_NOTIFY, CAP_SCHEDULE, CAP_VAR_READ,
    CAP_VAR_WRITE,
};
use rusera_mod_sdk::{encode_commands, Command};
use rusera_mod_wasm::manifest::{LoadOrderError, Manifest, ManifestError, Version};
use rusera_mod_wasm::runtime::{ModError, ModRuntime};
use rusera_mod_wasm::snapshot::{ModSnapshot, SnapshotError, SnapshotMigrator};

const HELLO_V1: &[u8] = include_bytes!("fixtures/hello_guest.wasm");
const HELLO_V2: &[u8] = include_bytes!("fixtures/hello_guest_v2.wasm");
const PROBE_WASM: &[u8] = include_bytes!("fixtures/probe_guest.wasm");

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

const PROBE_HOOKS: &[&str] = &[
    "open",
    "raw_get",
    "raw_set",
    "emit",
    "mutate_then_trap",
    "arm_snapshot_trap",
    "oob",
    "bad_op",
];

const DEFAULT_FUEL: u64 = 2_000_000;
const DEFAULT_MEM: usize = 4 * 1024 * 1024;
const DEFAULT_MAX_CMDS: usize = 64;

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

fn le_i64(bytes: &[u8]) -> i64 {
    i64::from_le_bytes(bytes[..8].try_into().unwrap())
}

fn le_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes[..8].try_into().unwrap())
}

// ---------------------------------------------------------------------------
// 用例 1：全链（加载 → Hook → Handle+CommandBuffer 写 → 快照）
// ---------------------------------------------------------------------------

#[test]
fn e2e_full_chain_load_hook_handle_commandbuffer_snapshot() {
    let mut rt = ModRuntime::new();
    rt.world_mut().set_var("affection", 10).unwrap();

    let gen = rt
        .load_mod(&hello_manifest("hello.guest", 1), HELLO_V1)
        .unwrap();
    assert_eq!(gen, 1, "首个个代际应为 1");
    assert_eq!(rt.generation("hello.guest"), Some(1));
    assert_eq!(rt.mod_ids(), vec!["hello.guest".to_string()]);
    {
        let w = rt.world();
        assert_eq!(
            w.console(),
            &["hello-guest ready (v1)".to_string()],
            "init 的 CommandBuffer 落盘"
        );
        assert_eq!(w.logs(), &[(2u8, "hello-guest init".to_string())]);
        assert!(w.denied().is_empty());
    }
    let mem = rt.memory_size_bytes("hello.guest").unwrap();
    assert!(mem >= 64 * 1024 && mem <= DEFAULT_MEM, "内存 {mem} 应在配额内");

    // ping：notify 命令 + 返回 b"pong"
    let ping = rt.call_hook("hello.guest", "ping", &[]).unwrap();
    assert_eq!(ping.output, b"pong");
    assert_eq!(ping.commands_applied, 1);
    assert!(ping.fuel_used > 0, "hook 执行必须消耗 fuel");
    {
        let w = rt.world();
        assert_eq!(
            w.notifications(),
            &[("hello.ping".to_string(), b"ok".to_vec())]
        );
    }

    // greet：首次打开句柄 → 读变量 → log/console/set_var/schedule/notify 五条命令 → 返回 counter
    let before = rt.world().applied_commands();
    let greet = rt.call_hook("hello.guest", "greet", &[]).unwrap();
    assert_eq!(greet.output, le_i64(&1i64.to_le_bytes()).to_le_bytes());
    assert_eq!(greet.commands_applied, 5);
    assert_eq!(rt.world().applied_commands() - before, 5);
    {
        let w = rt.world();
        assert_eq!(w.var("affection"), Some(11), "CommandBuffer 的 set_var 生效");
        assert_eq!(
            w.console(),
            &[
                "hello-guest ready (v1)".to_string(),
                "hello affection=10 counter=0".to_string()
            ]
        );
        assert_eq!(w.scheduled(), &[(10u64, "hello.ping".to_string())]);
        assert_eq!(w.notifications().len(), 2);
        assert_eq!(
            w.notifications()[1],
            ("hello.greet".to_string(), b"affection=10".to_vec())
        );
        assert_eq!(w.logs().len(), 2);
        assert_eq!(w.logs()[1], (2u8, "greet affection=10 counter=0".to_string()));
        assert_eq!(w.handles().len(), 1, "greet 打开了 affection 的句柄");
        assert!(w.denied().is_empty());

        let h_id = *w.handles().keys().next().unwrap();
        let rec = w.handle(h_id).unwrap();
        assert_eq!(rec.id, h_id);
        assert_eq!(rec.mod_id, "hello.guest");
        assert_eq!(rec.generation, 1);
        assert_eq!(rec.kind, "var");
        assert_eq!(rec.name, "affection");
    }
    let h_id = *rt.world().handles().keys().next().unwrap();

    // counter：复用缓存的句柄，自增并返回 16 字节双字段
    let counter = rt.call_hook("hello.guest", "counter", &[]).unwrap();
    assert_eq!(counter.commands_applied, 1);
    let mut expect = Vec::new();
    expect.extend_from_slice(&2i64.to_le_bytes());
    expect.extend_from_slice(&5i64.to_le_bytes());
    assert_eq!(counter.output, expect);
    assert_eq!(
        rt.world().console().last().unwrap(),
        "counter=2 bonus=5"
    );

    // 快照：guest 内部状态（不是宿主世界），payload 固定 24 字节
    let snap = rt.snapshot_mod("hello.guest").unwrap();
    assert_eq!(snap.mod_id, "hello.guest");
    assert_eq!(snap.generation, 1);
    assert_eq!(snap.state_schema, 1);
    assert_eq!(snap.payload.len(), 24);
    assert_eq!(le_i64(&snap.payload[0..8]), 2, "counter");
    assert_eq!(le_i64(&snap.payload[8..16]), 5, "bonus");
    assert_eq!(le_i64(&snap.payload[16..24]), h_id as i64, "cached handle");
    // 编码/解码往返一致（含格式版本 + 模 2^32 CRC）
    let bytes = snap.encode().unwrap();
    assert_eq!(ModSnapshot::decode(&bytes).unwrap(), snap);
    // 快照只含 guest 状态：world 的变量不进快照
    assert_eq!(rt.world().var("affection"), Some(11));

    // 再调一次 greet：counter 3，句柄复用同一 id（不重复开）
    let greet2 = rt.call_hook("hello.guest", "greet", &[]).unwrap();
    assert_eq!(greet2.output, 3i64.to_le_bytes());
    assert_eq!(rt.world().var("affection"), Some(12));
    assert_eq!(
        rt.world().console().last().unwrap(),
        "hello affection=11 counter=2"
    );
    assert_eq!(rt.world().handles().len(), 1, "缓存句柄被复用");
}

// ---------------------------------------------------------------------------
// 用例 2：代际热替换 + 语义快照迁移（schema 1 → 2，bonus 语义改成翻倍）
// ---------------------------------------------------------------------------

#[test]
fn e2e_hot_replace_with_semantic_snapshot_migration() {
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
    rt.world_mut().set_var("affection", 10).unwrap();

    let gen1 = rt
        .load_mod(&hello_manifest("hello.guest", 1), HELLO_V1)
        .unwrap();
    rt.call_hook("hello.guest", "greet", &[]).unwrap();
    let snap1 = rt.snapshot_mod("hello.guest").unwrap();
    assert_eq!(snap1.state_schema, 1);
    let old_handle = le_i64(&snap1.payload[16..24]);
    assert!(old_handle > 0);

    let gen2 = rt
        .replace_mod("hello.guest", &hello_manifest("hello.guest", 2), HELLO_V2)
        .unwrap();
    assert_eq!(gen2, gen1 + 1);
    assert_eq!(rt.generation("hello.guest"), Some(gen2));
    {
        let w = rt.world();
        assert_eq!(
            w.console().last().unwrap(),
            "hello-guest ready (v2)",
            "新代际的 init 已执行"
        );
        assert_eq!(w.var("affection"), Some(11), "世界变量不随热替换回滚");
    }
    let snap2 = rt.snapshot_mod("hello.guest").unwrap();
    assert_eq!(snap2.state_schema, 2);
    assert_eq!(snap2.generation, gen2);
    assert_eq!(snap2.payload.len(), 24);
    assert_eq!(le_i64(&snap2.payload[0..8]), 1, "counter 原样保留");
    assert_eq!(le_i64(&snap2.payload[8..16]), 10, "bonus 5→10（语义迁移）");
    assert_eq!(
        le_i64(&snap2.payload[16..24]),
        old_handle,
        "句柄 id 仍留在 guest 状态里 → 必然撞旧代际"
    );

    // 旧代际句柄：同一 mod 新代际使用 → 宿主 ERR_STALE_HANDLE(-3) → guest code 3。
    let before_applied = rt.world().applied_commands();
    let err = rt.call_hook("hello.guest", "greet", &[]).unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "hello.guest".into(),
            code: 3
        }
    );
    assert_eq!(rt.world().var("affection"), Some(11), "写未落盘");
    assert_eq!(rt.world().applied_commands(), before_applied);
    assert_eq!(
        le_i64(&rt.snapshot_mod("hello.guest").unwrap().payload[0..8]),
        1,
        "guest 状态未变"
    );

    // reset_handle 后重新开句柄：拿到属于新代际的新句柄
    rt.call_hook("hello.guest", "reset_handle", &[]).unwrap();
    let counter = rt.call_hook("hello.guest", "counter", &[]).unwrap();
    let mut expect = Vec::new();
    expect.extend_from_slice(&2i64.to_le_bytes());
    expect.extend_from_slice(&10i64.to_le_bytes());
    assert_eq!(counter.output, expect, "counter hook 也走 var_get 复用旧句柄？→ 用 open 后应成功");
    assert_eq!(
        rt.world().console().last().unwrap(),
        "counter=2 bonus=10"
    );

    let greet = rt.call_hook("hello.guest", "greet", &[]).unwrap();
    assert_eq!(greet.output, 3i64.to_le_bytes());
    assert_eq!(rt.world().var("affection"), Some(12));
    assert_eq!(
        rt.world().console().last().unwrap(),
        "hello affection=11 counter=2"
    );
    {
        let w = rt.world();
        assert_eq!(w.handles().len(), 2, "新旧句柄都留在表里（旧的可审计）");
        let newest = w.handles().values().max_by_key(|r| r.id).unwrap();
        assert_eq!(newest.generation, gen2);
        assert_ne!(newest.id as i64, old_handle);
        let old = w.handle(old_handle as u64).unwrap();
        assert_eq!(old.generation, gen1);
    }
}

// ---------------------------------------------------------------------------
// 用例 3：热替换失败原子回滚（旧代际原样保留）
// ---------------------------------------------------------------------------

#[test]
fn e2e_hot_replace_failure_keeps_old_generation() {
    // (a) 缺迁移步
    let mut rt = ModRuntime::new();
    rt.world_mut().set_var("affection", 10).unwrap();
    let gen1 = rt
        .load_mod(&hello_manifest("hello.guest", 1), HELLO_V1)
        .unwrap();
    rt.call_hook("hello.guest", "ping", &[]).unwrap();
    let err = rt
        .replace_mod("hello.guest", &hello_manifest("hello.guest", 2), HELLO_V2)
        .unwrap_err();
    assert_eq!(
        err,
        ModError::Snapshot(SnapshotError::MissingMigration { from: 1, to: 2 })
    );
    assert_eq!(rt.generation("hello.guest"), Some(gen1));
    assert_eq!(
        rt.call_hook("hello.guest", "ping", &[]).unwrap().output,
        b"pong"
    );
    assert_eq!(
        rt.snapshot_mod("hello.guest").unwrap().generation,
        gen1,
        "失败后快照仍来自旧代际"
    );

    // (b) id 不一致
    assert_eq!(
        rt.replace_mod("other.id", &hello_manifest("hello.guest", 1), HELLO_V1),
        Err(ModError::ReplacementIdMismatch {
            expected: "other.id".into(),
            found: "hello.guest".into()
        })
    );

    // (c) 未知 mod
    assert_eq!(
        rt.replace_mod("ghost", &hello_manifest("ghost", 1), HELLO_V1),
        Err(ModError::UnknownMod("ghost".into()))
    );

    // (d) 坏 wasm / 缺导出
    let err = rt
        .replace_mod("hello.guest", &hello_manifest("hello.guest", 1), b"not wasm")
        .unwrap_err();
    assert!(matches!(err, ModError::Wasm(_)), "{err:?}");
    let err = rt
        .replace_mod(
            "hello.guest",
            &hello_manifest("hello.guest", 1),
            &[0, 97, 115, 109, 1, 0, 0, 0],
        )
        .unwrap_err();
    assert_eq!(err, ModError::MissingExport("memory"));
    assert_eq!(rt.generation("hello.guest"), Some(gen1));
    assert_eq!(
        rt.call_hook("hello.guest", "ping", &[]).unwrap().output,
        b"pong"
    );

    // (e) 迁移成功但 manifest 与新 wasm 的 state_schema 不一致：拒载，旧实例保留
    let mut migrator = SnapshotMigrator::new();
    migrator.register(1, 2, |p| Ok(p.to_vec())).unwrap();
    let mut rt2 = ModRuntime::with_migrator(migrator);
    rt2.load_mod(&hello_manifest("hello.guest", 1), HELLO_V1)
        .unwrap();
    let err = rt2
        .replace_mod("hello.guest", &hello_manifest("hello.guest", 2), HELLO_V1)
        .unwrap_err();
    assert_eq!(
        err,
        ModError::StateSchemaMismatch {
            declared: 1,
            expected: 2
        }
    );
    assert_eq!(rt2.generation("hello.guest"), Some(1));
    assert_eq!(
        rt2.call_hook("hello.guest", "ping", &[]).unwrap().output,
        b"pong"
    );
    // 旧实例的 snapshot 仍可读（state schema 1）
    assert_eq!(rt2.snapshot_mod("hello.guest").unwrap().state_schema, 1);

    // (f) 迁移产出的 payload 不合 guest 期望（24 字节 → 25 字节）：guest restore 拒收，
    //     装载阶段原子失败，旧实例保留
    let mut migrator = SnapshotMigrator::new();
    migrator
        .register(1, 2, |p| {
            let mut out = p.to_vec();
            out.push(0);
            Ok(out)
        })
        .unwrap();
    let mut rt3 = ModRuntime::with_migrator(migrator);
    rt3.load_mod(&hello_manifest("hello.guest", 1), HELLO_V1)
        .unwrap();
    let err = rt3
        .replace_mod("hello.guest", &hello_manifest("hello.guest", 2), HELLO_V2)
        .unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "hello.guest".into(),
            code: 5
        }
    );
    assert_eq!(rt3.generation("hello.guest"), Some(1));
    assert_eq!(
        rt3.call_hook("hello.guest", "ping", &[]).unwrap().output,
        b"pong"
    );
    // restore 失败前的 v2 新代际 init 不应在 world 留下 console 行
    let lines = rt3.world_borrow().console().len();
    assert_eq!(lines, 1, "失败的新代际 init 不得污染 world；实际 {lines} 行");
}

// ---------------------------------------------------------------------------
// 用例 4：fuel 耗尽 → trap、实例毒化隔离、unload+reload 恢复
// ---------------------------------------------------------------------------

#[test]
fn e2e_fuel_exhaustion_isolates_and_poisons_instance() {
    let mut rt = ModRuntime::new();
    // 150k fuel 足够 init + 正常 hook，但跑不完 loop（1 次自增到 i64::MAX）
    let fuel = 150_000u64;
    let m = hello_manifest_fuel("hello.guest", fuel);
    let gen = rt.load_mod(&m, HELLO_V1).unwrap();
    let ping = rt.call_hook("hello.guest", "ping", &[]).unwrap();
    assert!(ping.fuel_used > 0 && ping.fuel_used < fuel, "fuel_used={}", ping.fuel_used);

    // 第二个实例保持可用，证隔离
    rt.load_mod(&hello_manifest("other.guest", 1), HELLO_V1)
        .unwrap();

    let err = rt.call_hook("hello.guest", "loop", &[]).unwrap_err();
    assert!(
        matches!(err, ModError::FuelExhausted { ref mod_id } if mod_id == "hello.guest"),
        "got {err:?}"
    );

    // 毒化：后续任何操作都被拒
    assert!(matches!(
        rt.call_hook("hello.guest", "ping", &[]),
        Err(ModError::Poisoned(_))
    ));
    assert!(matches!(rt.snapshot_mod("hello.guest"), Err(ModError::Poisoned(_))));
    assert!(matches!(
        rt.replace_mod("hello.guest", &hello_manifest("hello.guest", 1), HELLO_V1),
        Err(ModError::Poisoned(_))
    ));

    // 另一实例不受影响
    assert_eq!(
        rt.call_hook("other.guest", "ping", &[]).unwrap().output,
        b"pong"
    );

    // 恢复路径：unload + load（新代际、全新状态）
    rt.unload_mod("hello.guest").unwrap();
    let gen_new = rt.load_mod(&m, HELLO_V1).unwrap();
    assert!(gen_new > gen);
    assert_eq!(
        rt.call_hook("hello.guest", "ping", &[]).unwrap().output,
        b"pong"
    );
    // 新实例状态从零开始
    assert_eq!(le_i64(&rt.snapshot_mod("hello.guest").unwrap().payload[0..8]), 0);
}

// ---------------------------------------------------------------------------
// 用例 5：内存配额（增长被限 + 装载期配额不足拒载 + 隔离）
// ---------------------------------------------------------------------------

#[test]
fn e2e_memory_quota_limits_growth_and_isolates() {
    let mut rt = ModRuntime::new();
    let mem = 4 * 1024 * 1024;
    rt.load_mod(&hello_manifest_mem("hello.guest", mem), HELLO_V1)
        .unwrap();
    let before = rt.memory_size_bytes("hello.guest").unwrap();
    assert!(before >= 64 * 1024 && before <= mem, "before={before}");

    rt.load_mod(&hello_manifest("other.guest", 1), HELLO_V1)
        .unwrap();

    // hog：尝试 grow 64MiB → 配额拒绝
    let err = rt.call_hook("hello.guest", "hog", &[]).unwrap_err();
    assert!(
        matches!(err, ModError::MemoryLimit { ref mod_id, .. } if mod_id == "hello.guest"),
        "got {err:?}"
    );
    let after = rt.memory_size_bytes("hello.guest").unwrap();
    assert!(after <= mem, "after={after}");
    assert!(matches!(
        rt.call_hook("hello.guest", "counter", &[]),
        Err(ModError::Poisoned(_))
    ));
    // 隔离
    assert_eq!(
        rt.call_hook("other.guest", "ping", &[]).unwrap().output,
        b"pong"
    );

    // 配额小于模块最低内存需求：装载即拒（不落任何状态）
    let mut rt2 = ModRuntime::new();
    let err = rt2
        .load_mod(&hello_manifest_mem("hello.guest", 64 * 1024), HELLO_V1)
        .unwrap_err();
    assert!(
        matches!(err, ModError::MemoryLimit { ref mod_id, .. } if mod_id == "hello.guest"),
        "got {err:?}"
    );
    assert!(rt2.mod_ids().is_empty());
    assert!(rt2.world_borrow().console().is_empty());
}

// ---------------------------------------------------------------------------
// 用例 6：能力白名单 + 越权审计 + 命令批原子性 + 未声明 Hook / 未知 mod / guest 业务错
// ---------------------------------------------------------------------------

#[test]
fn e2e_capability_whitelist_and_denial_audit() {
    // (A) 缺 var.write：rogue 的 set_var 被拒 → guest ERR_DENIED(-1) → code 1；
    //     world 无变更，审计写入，实例不毒化
    let caps_no_write = [
        CAP_LOG,
        CAP_CONSOLE_WRITE,
        CAP_VAR_READ,
        CAP_SCHEDULE,
        CAP_NOTIFY,
        CAP_HANDLE_VAR,
    ];
    let mut rt = ModRuntime::new();
    rt.load_mod(&hello_manifest_caps("hello.guest", 1, &caps_no_write), HELLO_V1)
        .unwrap();
    rt.world_mut().set_var("affection", 10).unwrap();
    let err = rt.call_hook("hello.guest", "rogue", &[]).unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "hello.guest".into(),
            code: 1
        }
    );
    {
        let w = rt.world_borrow();
        assert_eq!(w.var("affection"), Some(10), "越权写未落盘");
        assert_eq!(w.console().len(), 1, "只有 init 写的那一行");
        assert_eq!(w.denied().len(), 1);
        let d = &w.denied()[0];
        assert_eq!(d.mod_id, "hello.guest");
        assert_eq!(d.generation, 1);
        assert_eq!(d.action, "cmd.var.write");
        assert_eq!(d.capability, "var.write");
    }
    // 实例未毒化：ping 仍可
    assert_eq!(
        rt.call_hook("hello.guest", "ping", &[]).unwrap().output,
        b"pong"
    );
    // guest 内部状态未变（flush 失败后没有 counter += 100）
    assert_eq!(
        le_i64(&rt.snapshot_mod("hello.guest").unwrap().payload[0..8]),
        0
    );

    // (B) 批原子性：greet 的 5 条命令里缺 schedule → 整批拒绝，前 4 条（含 set_var）也不落盘
    let caps_no_sched = [
        CAP_LOG,
        CAP_CONSOLE_WRITE,
        CAP_VAR_READ,
        CAP_VAR_WRITE,
        CAP_HANDLE_VAR,
    ];
    let mut rt = ModRuntime::new();
    rt.load_mod(&hello_manifest_caps("hello.guest", 1, &caps_no_sched), HELLO_V1)
        .unwrap();
    rt.world_mut().set_var("affection", 10).unwrap();
    let err = rt.call_hook("hello.guest", "greet", &[]).unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "hello.guest".into(),
            code: 1
        }
    );
    {
        let w = rt.world_borrow();
        assert_eq!(w.var("affection"), Some(10), "set_var 不得部分落盘");
        assert_eq!(w.console().len(), 1, "console 不得部分落盘");
        assert!(w.scheduled().is_empty());
        assert_eq!(w.notifications().len(), 0, "notify 不得部分落盘");
        assert_eq!(w.denied().len(), 1);
        assert_eq!(w.denied()[0].action, "cmd.schedule");
        assert_eq!(w.denied()[0].capability, "schedule");
        // 句柄打开与命令处于同一事务：hook 返回错误时同样回滚。
        assert_eq!(w.handles().len(), 0);
    }
    // 实例仍可用：counter 只需要 console.write（已授）与缓存句柄，不依赖 notify
    let counter = rt.call_hook("hello.guest", "counter", &[]).unwrap();
    assert_eq!(counter.output.len(), 16);
    assert_eq!(
        rt.world_borrow().console().last().unwrap(),
        "counter=1 bonus=5"
    );

    // (C) 缺 notify：ping 失败且审计 cmd.notify / notify
    let caps_no_notify = [
        CAP_LOG,
        CAP_CONSOLE_WRITE,
        CAP_VAR_READ,
        CAP_VAR_WRITE,
        CAP_SCHEDULE,
        CAP_HANDLE_VAR,
    ];
    let mut rt = ModRuntime::new();
    rt.load_mod(&hello_manifest_caps("hello.guest", 1, &caps_no_notify), HELLO_V1)
        .unwrap();
    let err = rt.call_hook("hello.guest", "ping", &[]).unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "hello.guest".into(),
            code: 1
        }
    );
    {
        let w = rt.world_borrow();
        assert_eq!(w.denied().len(), 1);
        assert_eq!(w.denied()[0].action, "cmd.notify");
        assert_eq!(w.denied()[0].capability, "notify");
    }

    // (D) 缺 handle.var：greet 的句柄打开被拒 → 审计 handle.open / handle.var
    let caps_no_handle = [
        CAP_LOG,
        CAP_CONSOLE_WRITE,
        CAP_VAR_READ,
        CAP_VAR_WRITE,
        CAP_SCHEDULE,
        CAP_NOTIFY,
    ];
    let mut rt = ModRuntime::new();
    rt.load_mod(&hello_manifest_caps("hello.guest", 1, &caps_no_handle), HELLO_V1)
        .unwrap();
    rt.world_mut().set_var("affection", 10).unwrap();
    let err = rt.call_hook("hello.guest", "greet", &[]).unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "hello.guest".into(),
            code: 1
        }
    );
    {
        let w = rt.world_borrow();
        assert_eq!(w.denied().len(), 1);
        assert_eq!(w.denied()[0].action, "handle.open");
        assert_eq!(w.denied()[0].capability, "handle.var");
        assert!(w.handles().is_empty());
        assert_eq!(w.var("affection"), Some(10));
    }

    // (E) 有 handle.var 但缺 var.read：开句柄成功，var_get 被拒 → 审计 handle.call / var.read
    let caps_no_read = [
        CAP_LOG,
        CAP_CONSOLE_WRITE,
        CAP_VAR_WRITE,
        CAP_SCHEDULE,
        CAP_NOTIFY,
        CAP_HANDLE_VAR,
    ];
    let mut rt = ModRuntime::new();
    rt.load_mod(&hello_manifest_caps("hello.guest", 1, &caps_no_read), HELLO_V1)
        .unwrap();
    rt.world_mut().set_var("affection", 10).unwrap();
    let err = rt.call_hook("hello.guest", "greet", &[]).unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "hello.guest".into(),
            code: 1
        }
    );
    {
        let w = rt.world_borrow();
        let d = w.denied();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].action, "handle.call");
        assert_eq!(d[0].capability, "var.read");
        assert_eq!(w.handles().len(), 0, "hook 失败，事务内打开的句柄同样回滚");
        assert_eq!(w.var("affection"), Some(10));
    }

    // (F) 未声明 Hook / 未知 mod / guest 业务错
    let mut rt = ModRuntime::new();
    rt.load_mod(&hello_manifest("hello.guest", 1), HELLO_V1).unwrap();
    assert_eq!(
        rt.call_hook("hello.guest", "not_declared", &[]),
        Err(ModError::HookNotDeclared("not_declared".into()))
    );
    assert_eq!(
        rt.call_hook("ghost", "ping", &[]),
        Err(ModError::UnknownMod("ghost".into()))
    );
    // bogus 已在 manifest 声明，但 guest 返回业务错 code 4：不毒化
    let err = rt.call_hook("hello.guest", "bogus", &[]).unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "hello.guest".into(),
            code: 4
        }
    );
    assert_eq!(
        rt.call_hook("hello.guest", "ping", &[]).unwrap().output,
        b"pong"
    );
}

// ---------------------------------------------------------------------------
// 用例 7：trap 隔离 + unload/reload 恢复 + 重复装载
// ---------------------------------------------------------------------------

#[test]
fn e2e_trap_isolated_and_unload_reload() {
    let mut rt = ModRuntime::new();
    let gen = rt.load_mod(&hello_manifest("hello.guest", 1), HELLO_V1).unwrap();
    rt.load_mod(&hello_manifest("other.guest", 1), HELLO_V1)
        .unwrap();

    let err = rt.call_hook("hello.guest", "trap", &[]).unwrap_err();
    assert!(
        matches!(err, ModError::Trap { ref mod_id, .. } if mod_id == "hello.guest"),
        "got {err:?}"
    );
    assert!(matches!(
        rt.call_hook("hello.guest", "ping", &[]),
        Err(ModError::Poisoned(_))
    ));
    assert!(matches!(rt.snapshot_mod("hello.guest"), Err(ModError::Poisoned(_))));
    // 隔离
    assert_eq!(
        rt.call_hook("other.guest", "ping", &[]).unwrap().output,
        b"pong"
    );
    // 重复装载
    assert_eq!(
        rt.load_mod(&hello_manifest("hello.guest", 1), HELLO_V1),
        Err(ModError::AlreadyLoaded("hello.guest".into()))
    );

    // unload + reload
    rt.unload_mod("hello.guest").unwrap();
    assert_eq!(rt.generation("hello.guest"), None);
    assert_eq!(
        rt.call_hook("hello.guest", "ping", &[]),
        Err(ModError::UnknownMod("hello.guest".into()))
    );
    let gen2 = rt.load_mod(&hello_manifest("hello.guest", 1), HELLO_V1).unwrap();
    assert!(gen2 > gen);
    assert_eq!(
        rt.call_hook("hello.guest", "ping", &[]).unwrap().output,
        b"pong"
    );
    assert_eq!(
        rt.unload_mod("ghost"),
        Err(ModError::UnknownMod("ghost".into()))
    );
}

// ---------------------------------------------------------------------------
// 用例 8：manifest 依赖 / 加载顺序 / 版本门 / 环 / 重复 id / 缺失依赖
// ---------------------------------------------------------------------------

#[test]
fn e2e_dependencies_and_load_order() {
    let lib = hello_manifest_versioned("trait.lib", "1.2.0", &[]);
    let app = hello_manifest_versioned("story.app", "0.1.0", &[("trait.lib", "1.0.0")]);

    // 依赖先于依赖者（即使输入数组里 app 在前）
    let mut rt = ModRuntime::new();
    let order = rt
        .load_all(&[
            (app.clone(), HELLO_V1.to_vec()),
            (lib.clone(), HELLO_V1.to_vec()),
        ])
        .unwrap();
    assert_eq!(order, vec!["trait.lib".to_string(), "story.app".to_string()]);
    assert_eq!(rt.mod_ids(), vec!["story.app".to_string(), "trait.lib".to_string()]);
    assert_eq!(
        rt.world_borrow().console(),
        &[
            "hello-guest ready (v1)".to_string(),
            "hello-guest ready (v1)".to_string()
        ]
    );

    // 版本不满足：整批预校验失败，一个都不装载
    let app_need2 = hello_manifest_versioned("story.app", "0.1.0", &[("trait.lib", "2.0.0")]);
    let mut rt2 = ModRuntime::new();
    let err = rt2
        .load_all(&[
            (app_need2.clone(), HELLO_V1.to_vec()),
            (lib.clone(), HELLO_V1.to_vec()),
        ])
        .unwrap_err();
    assert_eq!(
        err,
        ModError::DependencyUnsatisfied {
            mod_id: "story.app".into(),
            dependency: "trait.lib".into(),
            required: Version::parse("2.0.0").unwrap()
        }
    );
    assert!(rt2.mod_ids().is_empty());
    assert!(rt2.world_borrow().console().is_empty());

    // 单装缺依赖
    let mut rt3 = ModRuntime::new();
    assert_eq!(
        rt3.load_mod(&app, HELLO_V1),
        Err(ModError::DependencyUnsatisfied {
            mod_id: "story.app".into(),
            dependency: "trait.lib".into(),
            required: Version::parse("1.0.0").unwrap()
        })
    );
    // 前置依赖已装、版本够 → 成功
    rt3.load_mod(&lib, HELLO_V1).unwrap();
    rt3.load_mod(&app, HELLO_V1).unwrap();
    assert_eq!(rt3.mod_ids(), vec!["story.app".to_string(), "trait.lib".to_string()]);

    // 环
    let a = hello_manifest_versioned("a.mod", "0.1.0", &[("b.mod", "0.1.0")]);
    let b = hello_manifest_versioned("b.mod", "0.1.0", &[("a.mod", "0.1.0")]);
    let mut rt4 = ModRuntime::new();
    let err = rt4
        .load_all(&[(a.clone(), HELLO_V1.to_vec()), (b.clone(), HELLO_V1.to_vec())])
        .unwrap_err();
    assert!(matches!(err, ModError::LoadOrder(LoadOrderError::Cycle(_))), "{err:?}");
    // 重复 id
    let err = rt4
        .load_all(&[(a.clone(), HELLO_V1.to_vec()), (a.clone(), HELLO_V1.to_vec())])
        .unwrap_err();
    assert_eq!(
        err,
        ModError::LoadOrder(LoadOrderError::DuplicateId("a.mod".into()))
    );
    // 拼图缺一块
    let err = rt4.load_all(&[(a, HELLO_V1.to_vec())]).unwrap_err();
    assert_eq!(
        err,
        ModError::LoadOrder(LoadOrderError::MissingDependency {
            mod_id: "a.mod".into(),
            dependency: "b.mod".into()
        })
    );
    assert!(rt4.mod_ids().is_empty());
}

// ---------------------------------------------------------------------------
// 用例 9：装载期契约校验（manifest / ABI / schema / wasm）
// ---------------------------------------------------------------------------

#[test]
fn e2e_abi_schema_and_manifest_validation_at_load() {
    let mut rt = ModRuntime::new();

    // manifest abi_version 不支持
    let m = hello_manifest("hello.guest", 1).replace("\"abi_version\":1", "\"abi_version\":2");
    let err = rt.load_mod(&m, HELLO_V1).unwrap_err();
    assert_eq!(
        err,
        ModError::Manifest(ManifestError::UnsupportedAbi {
            found: 2,
            supported: ABI_VERSION
        })
    );

    // 未知能力
    let m = hello_manifest("hello.guest", 1)
        .replace("\"capabilities\":[", "\"capabilities\":[\"root.shell\",");
    assert_eq!(
        rt.load_mod(&m, HELLO_V1).unwrap_err(),
        ModError::Manifest(ManifestError::UnknownCapability("root.shell".into()))
    );

    // 未知字段（deny_unknown_fields）
    let m = hello_manifest("hello.guest", 1)
        .replace("\"hooks\":[", "\"evil\":true,\"hooks\":[");
    assert!(matches!(
        rt.load_mod(&m, HELLO_V1).unwrap_err(),
        ModError::Manifest(ManifestError::Json(_))
    ));

    // 非法 limits
    let m = hello_manifest("hello.guest", 1)
        .replace("\"fuel_per_call\":2000000", "\"fuel_per_call\":0");
    assert_eq!(
        rt.load_mod(&m, HELLO_V1).unwrap_err(),
        ModError::Manifest(ManifestError::BadLimits("fuel_per_call"))
    );
    let m = hello_manifest("hello.guest", 1)
        .replace("\"memory_bytes\":4194304", "\"memory_bytes\":1024");
    assert_eq!(
        rt.load_mod(&m, HELLO_V1).unwrap_err(),
        ModError::Manifest(ManifestError::BadLimits("memory_bytes"))
    );
    let m = hello_manifest("hello.guest", 1)
        .replace("\"max_commands_per_flush\":64", "\"max_commands_per_flush\":0");
    assert_eq!(
        rt.load_mod(&m, HELLO_V1).unwrap_err(),
        ModError::Manifest(ManifestError::BadLimits("max_commands_per_flush"))
    );

    // manifest schema=2 与 guest 导出的 schema=1 不一致
    let err = rt.load_mod(&hello_manifest("hello.guest", 2), HELLO_V1).unwrap_err();
    assert_eq!(
        err,
        ModError::StateSchemaMismatch {
            declared: 1,
            expected: 2
        }
    );
    assert!(rt.mod_ids().is_empty());

    // 坏 wasm
    let err = rt
        .load_mod(&hello_manifest("hello.guest", 1), b"not a wasm module")
        .unwrap_err();
    assert!(matches!(err, ModError::Wasm(_)), "{err:?}");

    // 合法但缺导出的最小 wasm
    let err = rt
        .load_mod(&hello_manifest("hello.guest", 1), &[0, 97, 115, 109, 1, 0, 0, 0])
        .unwrap_err();
    assert_eq!(err, ModError::MissingExport("memory"));

    // 过大模块（> 32MiB）在编译前即拒
    let big = vec![0u8; 32 * 1024 * 1024 + 1];
    let err = rt
        .load_mod(&hello_manifest("hello.guest", 1), &big)
        .unwrap_err();
    assert!(
        matches!(err, ModError::Wasm(ref msg) if msg.contains("too large")),
        "{err:?}"
    );
}

// ---------------------------------------------------------------------------
// 用例 10：跨 mod 句柄隔离 + 句柄操作语义 + 越界内存访问 trap
// ---------------------------------------------------------------------------

#[test]
fn e2e_handle_isolation_across_mods_and_ops() {
    let mut rt = ModRuntime::new();
    rt.world_mut().set_var("affection", 10).unwrap();
    rt.load_mod(&hello_manifest("hello.guest", 1), HELLO_V1).unwrap();
    rt.load_mod(&probe_manifest("probe.guest", ALL_CAPS, 4), PROBE_WASM)
        .unwrap();
    assert_eq!(
        rt.world().console(),
        &[
            "hello-guest ready (v1)".to_string(),
            "probe ready".to_string()
        ]
    );

    let greet = rt.call_hook("hello.guest", "greet", &[]).unwrap();
    assert_eq!(greet.output, 1i64.to_le_bytes());
    let handle_hello = *rt.world().handles().keys().next().unwrap();

    // probe 拿 hello 的句柄 → ERR_INVALID_HANDLE(-2) → guest code 2
    let err = rt
        .call_hook("probe.guest", "raw_get", &handle_hello.to_le_bytes())
        .unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "probe.guest".into(),
            code: 2
        }
    );

    // probe 自己 open affection → 新句柄 id（与 hello 的句柄不同）
    let out = rt.call_hook("probe.guest", "open", b"affection").unwrap();
    assert_eq!(out.output.len(), 8);
    let probe_handle = le_u64(&out.output);
    assert_ne!(probe_handle, handle_hello);
    assert_eq!(probe_handle, 2, "句柄 id 单调递增");

    // raw_get 自己句柄 → 读到 11
    let v = rt
        .call_hook("probe.guest", "raw_get", &probe_handle.to_le_bytes())
        .unwrap();
    assert_eq!(le_i64(&v.output), 11);

    // raw_set：直接 host_handle_call（不走命令缓冲），立即生效
    let mut input = Vec::new();
    input.extend_from_slice(&probe_handle.to_le_bytes());
    input.extend_from_slice(&77i64.to_le_bytes());
    rt.call_hook("probe.guest", "raw_set", &input).unwrap();
    assert_eq!(rt.world().var("affection"), Some(77));

    // 跨 mod 仍是 invalid（先校 mod 归属，再校代际）
    let err = rt
        .call_hook("probe.guest", "raw_get", &handle_hello.to_le_bytes())
        .unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "probe.guest".into(),
            code: 2
        }
    );

    // open 不存在的变量 → ERR_NOT_FOUND(-5) → code 5
    let err = rt.call_hook("probe.guest", "open", b"no.such.var").unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "probe.guest".into(),
            code: 5
        }
    );

    // 未知 op=99 → ERR_BAD_ARGS(-4) → code 4
    let err = rt
        .call_hook("probe.guest", "bad_op", &probe_handle.to_le_bytes())
        .unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "probe.guest".into(),
            code: 4
        }
    );

    // 越界内存访问 → wasm trap → ModError::Trap，probe 毒化，hello 仍可用
    let err = rt.call_hook("probe.guest", "oob", &[]).unwrap_err();
    assert!(
        matches!(err, ModError::Trap { ref mod_id, .. } if mod_id == "probe.guest"),
        "got {err:?}"
    );
    assert!(matches!(
        rt.call_hook("probe.guest", "open", b"affection"),
        Err(ModError::Poisoned(_))
    ));
    assert_eq!(
        rt.call_hook("hello.guest", "ping", &[]).unwrap().output,
        b"pong"
    );
}

// ---------------------------------------------------------------------------
// 用例 11：裸 CommandBuffer wire 校验（count 上限 / 未知 tag / 能力拒绝）
// ---------------------------------------------------------------------------

#[test]
fn e2e_raw_command_wire_validation() {
    // 上限 max_commands_per_flush=2
    let mut rt = ModRuntime::new();
    rt.load_mod(&probe_manifest("probe.guest", ALL_CAPS, 2), PROBE_WASM)
        .unwrap();
    rt.world_mut().set_var("affection", 1).unwrap();

    // 合法 2 条 → 全批应用
    let cmds = vec![
        Command::WriteConsole("via-wire".into()),
        Command::SetVar {
            name: "affection".into(),
            value: 42,
        },
    ];
    let bytes = encode_commands(&cmds).unwrap();
    let before = rt.world_borrow().applied_commands();
    rt.call_hook("probe.guest", "emit", &bytes).unwrap();
    {
        let w = rt.world_borrow();
        assert_eq!(w.var("affection"), Some(42));
        assert_eq!(w.console().last().unwrap(), "via-wire");
        assert_eq!(w.console().len(), 2);
        assert_eq!(w.applied_commands() - before, 2);
        assert!(w.denied().is_empty());
    }

    // 超上限（3 条 > 2）→ ERR_TOO_MANY_COMMANDS(-6) → code 6，且整批不落盘
    let bytes3 = encode_commands(&[
        Command::WriteConsole("a".into()),
        Command::WriteConsole("b".into()),
        Command::WriteConsole("c".into()),
    ])
    .unwrap();
    let err = rt.call_hook("probe.guest", "emit", &bytes3).unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "probe.guest".into(),
            code: 6
        }
    );
    assert_eq!(rt.world_borrow().console().len(), 2, "批内一条都不落盘");

    // 未知 tag → ERR_BAD_ARGS(-4) → code 4
    let err = rt
        .call_hook("probe.guest", "emit", &[1, 0, 0, 0, 0xFF])
        .unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "probe.guest".into(),
            code: 4
        }
    );

    // 缺 notify 能力：同一条 notify 命令 → ERR_DENIED(-1) → code 1 + 审计，且不部分落盘
    let caps_no_notify = [
        CAP_LOG,
        CAP_CONSOLE_WRITE,
        CAP_VAR_READ,
        CAP_VAR_WRITE,
        CAP_SCHEDULE,
        CAP_HANDLE_VAR,
    ];
    let mut rt2 = ModRuntime::new();
    rt2.load_mod(
        &probe_manifest("probe.guest", &caps_no_notify, 16),
        PROBE_WASM,
    )
    .unwrap();
    rt2.world_mut().set_var("affection", 5).unwrap();
    let bytes = encode_commands(&[
        Command::SetVar {
            name: "affection".into(),
            value: 500,
        },
        Command::Notify {
            channel: "probe.n".into(),
            payload: b"x".to_vec(),
        },
    ])
    .unwrap();
    let err = rt2.call_hook("probe.guest", "emit", &bytes).unwrap_err();
    assert_eq!(
        err,
        ModError::GuestError {
            mod_id: "probe.guest".into(),
            code: 1
        }
    );
    {
        let w = rt2.world_borrow();
        assert_eq!(w.var("affection"), Some(5), "整批拒绝：set_var 不得先执行");
        assert!(w.notifications().is_empty());
        assert_eq!(w.denied().len(), 1);
        assert_eq!(w.denied()[0].action, "cmd.notify");
        assert_eq!(w.denied()[0].capability, "notify");
    }
    // 实例未毒化
    let out = rt2.call_hook("probe.guest", "open", b"affection").unwrap();
    assert_eq!(out.output.len(), 8);
}

#[test]
fn e2e_host_import_mutations_commit_only_after_hook_success() {
    let mut rt = ModRuntime::new();
    rt.load_mod(&probe_manifest("probe.guest", ALL_CAPS, 4), PROBE_WASM)
        .unwrap();
    rt.world_mut().set_var("affection", 10).unwrap();
    let opened = rt.call_hook("probe.guest", "open", b"affection").unwrap();
    let handle = le_u64(&opened.output);
    assert_eq!(rt.world_borrow().handles().len(), 1);
    assert!(rt.world_borrow().logs().is_empty());

    let mut input = Vec::new();
    input.extend_from_slice(&handle.to_le_bytes());
    input.extend_from_slice(&99i64.to_le_bytes());
    let err = rt
        .call_hook("probe.guest", "mutate_then_trap", &input)
        .unwrap_err();
    assert!(matches!(err, ModError::Trap { ref mod_id, .. } if mod_id == "probe.guest"));
    let world = rt.world_borrow();
    assert_eq!(world.var("affection"), Some(10), "handle write rolled back");
    assert!(world.logs().is_empty(), "host log rolled back");
    assert_eq!(world.handles().len(), 1, "new handle rolled back");
    drop(world);
    assert!(matches!(
        rt.call_hook("probe.guest", "raw_get", &handle.to_le_bytes()),
        Err(ModError::Poisoned(_))
    ));
}

#[test]
fn e2e_snapshot_mod_id_must_match_target_and_replace_failure_does_not_poison() {
    let mut rt = ModRuntime::new();
    rt.load_mod(&hello_manifest("hello.guest", 1), HELLO_V1)
        .unwrap();
    let wrong = ModSnapshot::new("other.guest", 1, 1, vec![0; 24]);
    let err = rt
        .load_mod_with_snapshot(Manifest::parse(&hello_manifest("a.guest", 1)).unwrap(), HELLO_V1, Some(wrong))
        .unwrap_err();
    assert!(matches!(err, ModError::Snapshot(SnapshotError::ModIdMismatch { .. })));

    let mut rt = ModRuntime::new();
    rt.load_mod(&probe_manifest("probe.guest", ALL_CAPS, 4), PROBE_WASM)
        .unwrap();
    let generation = rt.generation("probe.guest").unwrap();
    rt.call_hook("probe.guest", "arm_snapshot_trap", &[]).unwrap();
    let err = rt
        .replace_mod(
            "probe.guest",
            &probe_manifest("probe.guest", ALL_CAPS, 4),
            PROBE_WASM,
        )
        .unwrap_err();
    assert!(matches!(err, ModError::Trap { .. }), "{err:?}");
    assert_eq!(rt.generation("probe.guest"), Some(generation));
    assert_eq!(
        rt.call_hook("probe.guest", "open", b"affection"),
        Err(ModError::GuestError { mod_id: "probe.guest".into(), code: 5 }),
        "旧实例仍可执行（仅因变量不存在返回业务错误），未因准备阶段失败被 poison"
    );
}
