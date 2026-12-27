//! `ModuleHost` 门面与 runtime/store/save 接线端口（W15-M ③，时间允许项）。
//!
//! 本模块把 [`ModRuntime`] 包成壳层（kernel / 桌面 / 安卓）可直接消费的薄门面，
//! 并定义一个原子**存档端口 trait**：
//!
//! - [`ModSavePort`]：把 [`ModSnapshot`] 信封持久化进 `rusera-vm-save`（.rt2 侧车 / 存档槽）；
//!
//! 具体端口实现跨 crate（`rusera-vm-save` / `rusera-vm-store`），本 lane 只允许改
//! `crates/rusera-mod-wasm/**`，故端口实现由 kernel 接线 lane 完成（见交付消息「需组长接线」）。
//! 能力白名单 / fuel / 内存配额 / trap 归类 / poison / 事务命令已在 [`crate::runtime`] 落地，
//! 本门面不重复实现这些机制。
//!
//! 接线现状（如实登记）：
//! - save 端口的**编排**已落地：[`ModuleHost::persist_all_snapshots`] 与
//!   [`ModuleHost::load_mod_with_saved_state`]（后者经 `ModRuntime::load_mod_with_snapshot`
//!   走 schema 迁移 + `rusera_restore`）；
//! 未实际接线的 store 端口不保留空 trait；接线时由拥有持久化语义的 crate 提供
//! 完整实现与调用点。

use std::fmt;

use crate::runtime::{HookResult, ModError, ModRuntime};
use crate::snapshot::ModSnapshot;
use crate::world::World;

/// 端口实现方错误（持久化 / 存储后端失败）；与运行时 [`ModError`] 区分，便于壳层分别上报。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPortError {
    pub port: &'static str,
    pub message: String,
}

impl HostPortError {
    pub fn new(port: &'static str, message: impl Into<String>) -> Self {
        Self {
            port,
            message: message.into(),
        }
    }
}

impl fmt::Display for HostPortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "mod host port {:?} failed: {}", self.port, self.message)
    }
}

impl std::error::Error for HostPortError {}

/// 宿主门面错误：运行时错误或端口错误。
#[derive(Debug)]
pub enum HostError {
    /// mod 运行时（装载 / hook / 快照 / 迁移）失败。
    Runtime(ModError),
    /// save/store 端口后端失败。
    Port(HostPortError),
}

impl From<ModError> for HostError {
    fn from(value: ModError) -> Self {
        Self::Runtime(value)
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Runtime(e) => write!(f, "{e}"),
            Self::Port(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for HostError {}

/// 存档端口：kernel 侧接 `rusera-vm-save`。
///
/// 实现方负责把快照信封映射到具体存档槽 / `.rt2` 侧车；`mod_id` 与代际已在
/// [`ModSnapshot`] 信封内。批量保存必须原子提交全部帧或全部不提交（端口可用
/// 单个事务/临时文件 rename 实现），门面不会在部分写入后继续。
pub trait ModSavePort {
    /// 原子保存本批快照（各自覆盖对应 mod 的最近快照）。
    fn save_snapshots(&mut self, snapshots: &[ModSnapshot]) -> Result<(), HostPortError>;
    /// 读取某 mod 最近一次保存的快照；无记录返回 `Ok(None)`。
    fn load_snapshot(&mut self, mod_id: &str) -> Result<Option<ModSnapshot>, HostPortError>;
}

/// 壳层门面：薄封装 [`ModRuntime`] 生命周期 + 快照持久化编排。
#[derive(Debug)]
pub struct ModuleHost {
    runtime: ModRuntime,
}

impl Default for ModuleHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ModuleHost {
    pub fn new() -> Self {
        Self {
            runtime: ModRuntime::new(),
        }
    }

    /// 用既有运行时构造（例如注入自定义 [`crate::snapshot::SnapshotMigrator`]）。
    pub fn with_runtime(runtime: ModRuntime) -> Self {
        Self { runtime }
    }

    pub fn runtime(&self) -> &ModRuntime {
        &self.runtime
    }

    pub fn runtime_mut(&mut self) -> &mut ModRuntime {
        &mut self.runtime
    }

    /// 只读语义世界（日志 / 控制台 / 变量 / 句柄 / 越权审计）。
    pub fn world(&self) -> std::cell::Ref<'_, World> {
        self.runtime.world()
    }

    /// 排他访问世界，仅供宿主初始化/测试装配；guest 运行期没有写句柄。
    pub fn world_mut(&mut self) -> std::cell::RefMut<'_, World> {
        self.runtime.world_mut()
    }

    pub fn load_mod(&mut self, manifest_json: &str, wasm: &[u8]) -> Result<u64, ModError> {
        self.runtime.load_mod(manifest_json, wasm)
    }

    pub fn load_all(&mut self, mods: &[(String, Vec<u8>)]) -> Result<Vec<String>, ModError> {
        self.runtime.load_all(mods)
    }

    pub fn call_hook(
        &mut self,
        mod_id: &str,
        hook: &str,
        input: &[u8],
    ) -> Result<HookResult, ModError> {
        self.runtime.call_hook(mod_id, hook, input)
    }

    pub fn unload_mod(&mut self, mod_id: &str) -> Result<(), ModError> {
        self.runtime.unload_mod(mod_id)
    }

    pub fn replace_mod(
        &mut self,
        mod_id: &str,
        manifest_json: &str,
        wasm: &[u8],
    ) -> Result<u64, ModError> {
        self.runtime.replace_mod(mod_id, manifest_json, wasm)
    }

    pub fn snapshot_mod(&mut self, mod_id: &str) -> Result<ModSnapshot, ModError> {
        self.runtime.snapshot_mod(mod_id)
    }

    pub fn mod_ids(&self) -> Vec<String> {
        self.runtime.mod_ids()
    }

    pub fn generation(&self, mod_id: &str) -> Option<u64> {
        self.runtime.generation(mod_id)
    }

    /// 先把所有已装载 mod 的当前快照按 `mod_ids` 字典序取齐，再整批原子提交到
    /// save 端口，返回成功帧数。任一运行时取帧失败时端口尚未被调用。
    ///
    /// 任一 mod 快照失败（poisoned / trap / fuel）即返回 [`HostError::Runtime`]；
    /// 端口整批提交失败返回 [`HostError::Port`]。
    pub fn persist_all_snapshots(
        &mut self,
        save: &mut dyn ModSavePort,
    ) -> Result<usize, HostError> {
        let ids = self.runtime.mod_ids();
        let mut snapshots = Vec::with_capacity(ids.len());
        for mod_id in &ids {
            let snapshot = self.runtime.snapshot_mod(mod_id)?;
            snapshots.push(snapshot);
        }
        save.save_snapshots(&snapshots).map_err(HostError::Port)?;
        Ok(snapshots.len())
    }

    /// 装载 mod 并从 save 端口恢复状态：
    /// 先取该 mod 最近快照；schema 一致直接 `rusera_restore`，不一致经运行时迁移表迁移；
    /// 无快照则全新 `rusera_init`。manifest 解析失败归 [`HostError::Runtime`]。
    pub fn load_mod_with_saved_state(
        &mut self,
        manifest_json: &str,
        wasm: &[u8],
        save: &mut dyn ModSavePort,
    ) -> Result<u64, HostError> {
        let manifest = crate::manifest::Manifest::parse(manifest_json)
            .map_err(ModError::Manifest)?;
        let snapshot = save
            .load_snapshot(&manifest.id)
            .map_err(HostError::Port)?;
        self.runtime
            .load_mod_with_snapshot(manifest, wasm, snapshot)
            .map_err(HostError::from)
    }
}
