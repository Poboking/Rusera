//! 宿主冷启动与单次 hook 延迟实测（wasmi 2.0.6，纯 Rust）。
//!
//! 运行：`cargo run --release --example cold_start -- [iters]`
//! 输出：首次装载（引擎创建 + wasm 编译校验 + 实例化 + init）耗时、
//! N 次全新运行时装载的均值、以及已装载实例的单次 hook 均值。
//! 仅作桌面端替代测量；Android 真机冷启动见交付报告 TODO(verify)。

use std::time::Instant;

use rusera_mod_sdk::abi::{
    ABI_VERSION, CAP_CONSOLE_WRITE, CAP_HANDLE_VAR, CAP_LOG, CAP_NOTIFY, CAP_SCHEDULE,
    CAP_VAR_READ, CAP_VAR_WRITE,
};
use rusera_mod_wasm::runtime::ModRuntime;

const HELLO_WASM: &[u8] = include_bytes!("../tests/fixtures/hello_guest.wasm");

fn manifest_json() -> String {
    let caps = [
        CAP_LOG,
        CAP_CONSOLE_WRITE,
        CAP_VAR_READ,
        CAP_VAR_WRITE,
        CAP_SCHEDULE,
        CAP_NOTIFY,
        CAP_HANDLE_VAR,
    ]
    .iter()
    .map(|s| format!("\"{s}\""))
    .collect::<Vec<_>>()
    .join(",");
    let hooks = ["ping", "greet", "counter"]
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"id\":\"cold.start\",\"version\":\"1.0.0\",\"abi_version\":{ABI_VERSION},\
         \"state_schema\":1,\"capabilities\":[{caps}],\"hooks\":[{hooks}],\
         \"dependencies\":[],\"limits\":{{\"fuel_per_call\":2000000,\
         \"memory_bytes\":4194304,\"max_commands_per_flush\":64}}}}"
    )
}

fn main() {
    let iters: u32 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(20)
        .max(1);
    let manifest = manifest_json();

    // 首次：引擎创建 + 模块编译 + 校验 + 实例化 + init
    let t0 = Instant::now();
    let mut rt = ModRuntime::new();
    let gen = rt.load_mod(&manifest, HELLO_WASM).expect("load guest");
    let first_load = t0.elapsed();
    println!(
        "first_load_ms={:.3} (generation={gen}, wasm_bytes={})",
        first_load.as_secs_f64() * 1000.0,
        HELLO_WASM.len()
    );

    // hook 延迟：已装载实例，20 次热身 + iters 次 ping
    for _ in 0..20 {
        rt.call_hook("cold.start", "ping", &[]).expect("warmup ping");
    }
    let t1 = Instant::now();
    for _ in 0..iters {
        rt.call_hook("cold.start", "ping", &[]).expect("ping");
    }
    let hook = t1.elapsed();
    println!(
        "hook_avg_us={:.3} (n={iters}, output=ping)",
        hook.as_secs_f64() * 1e6 / iters as f64
    );

    // 冷装载均值：每次全新 ModRuntime（引擎 + 编译 + 实例化 + init）
    let t2 = Instant::now();
    for _ in 0..iters {
        let mut r = ModRuntime::new();
        r.load_mod(&manifest, HELLO_WASM).expect("load guest");
    }
    let avg_load = t2.elapsed();
    println!(
        "cold_load_avg_ms={:.3} (n={iters})",
        avg_load.as_secs_f64() * 1000.0 / iters as f64
    );
}
