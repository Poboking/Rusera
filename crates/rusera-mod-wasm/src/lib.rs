//! `rusera-mod-wasm` — M5b 新 WASM-only mod 宿主运行时。
//!
//! 选型（见 `docs/agent/CONTRACT-RUST-KERNEL.md` §0.4 K8b / §2.5.6 / §3.2 M5b）：
//! - 默认且唯一的执行引擎是纯 Rust 解释器 `wasmi`（钉死 `=2.0.6`，MIT/Apache-2.0）。
//!   `wasmtime` 只在实测对比里出现，不默认、不引入依赖。
//! - 不实现 Lua VM。mod 只能是 `wasm32` 的 core wasm 模块；不带 Component Model、
//!   不带 WASI。ABI 是自研的版本化线性内存 wire 协议（`rusera-mod-sdk::abi`），
//!   WIT 仅作 IDL 文档（见 `docs/abi/rusera-mod.wit.md`），不产出 component 二进制。
//! - 装载链：`manifest`（能力/钩子/依赖/配额/state_schema）→ `wasmi::Module` 验证 →
//!   `rusera_abi_version` / `rusera_state_schema` 导出校验 → `rusera_init`。
//! - 隔离：每实例独立 `Store`；fuel 按次调用配额；线性内存与表增长走 `StoreLimits`
//!   （超限 trap）；trap/超配额后实例被 poison，不再接受调用；恢复路径是
//!   `unload_mod` 后重新 `load_mod`（新代际、全新状态）。
//! - 事务：guest 的副作用先进入命令缓冲，hook 成功返回后由宿主按能力白名单整批
//!   校验并应用；guest 报错/越权/trap 时丢弃缓冲，不留半截状态。
//! - 热替换：`replace_mod` 读取旧实例快照 → 按 `SnapshotMigrator` 迁移 payload →
//!   新实例 `init` + `restore` → 成功后整体换入，任何一步失败旧实例原样保留。

pub mod host;
pub mod manifest;
pub mod runtime;
pub mod snapshot;
pub mod world;

pub use host::{HostError, HostPortError, ModuleHost, ModSavePort};
pub use manifest::{Dependency, Limits, LoadOrderError, Manifest, ManifestError, Version};
pub use runtime::{HookResult, ModError, ModRuntime};
pub use snapshot::{ModSnapshot, SnapshotError, SnapshotMigrator};
pub use world::{Denial, HandleRecord, World};
