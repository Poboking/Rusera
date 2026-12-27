//! W28-L4：Kotlin `core/patch/ManifestLoader.kt`（93 行）完整 Rust 移植。
//!
//! 声明事务装载器：磁盘 Manifest 字节流 → [`crate::manifest_codec::ManifestCodec::decode`]
//! → [`crate::declaration_registry::DeclarationRegistry`] → `add_package`（链接序）
//! → `freeze` → 冻结快照 [`crate::declaration_registry::DeclarationSnapshot`]。
//!
//! fail-closed（整包拒绝，不返回半成品）：
//! 1. 先把**全部** Manifest 解码完毕，任一坏档在构造 registry 之前整体抛出；
//! 2. 全部成功后才构造唯一一个 registry，按入参顺序 addPackage；
//! 3. freeze 期任一冲突整体抛出，不返回快照。
//!
//! 纯函数式装配：每次 load 新建独立 registry 与快照，不持有可变全局。
//! 锚：ManifestLoader.kt:30（object）、`:41`（load）、`:72`（loadDescriptors）。

use std::collections::HashMap;

use crate::declaration_registry::{
    DeclarationConflictException, DeclarationRegistry, DeclarationRegistryError, DeclarationSnapshot,
};
use crate::manifest_codec::ManifestFormatException;
use crate::model::ModuleDescriptor;

/// 一份待装载的 Manifest 来源（ManifestLoader.kt:9）。
///
/// `name` 原样作为 `DeclarationSite.source` 进入冲突报告（文件名 / 容器标识）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestSource {
    pub name: String,
    pub bytes: Vec<u8>,
}

impl ManifestSource {
    pub fn new(name: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        Self { name: name.into(), bytes: bytes.into() }
    }
}

/// 装载失败：解码坏档 / 追加状态错误 / 声明冲突三选一（均整包拒绝）。
#[derive(Debug)]
pub enum ManifestLoadError {
    Decode(ManifestFormatException),
    Registry(DeclarationRegistryError),
    Conflict(DeclarationConflictException),
}

impl std::fmt::Display for ManifestLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ManifestLoadError::Decode(e) => write!(f, "Manifest 解码失败：{e}"),
            ManifestLoadError::Registry(e) => write!(f, "Manifest 装载失败：{e}"),
            ManifestLoadError::Conflict(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for ManifestLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ManifestLoadError::Decode(e) => Some(e),
            ManifestLoadError::Registry(e) => Some(e),
            ManifestLoadError::Conflict(e) => Some(e),
        }
    }
}

/// 声明事务装载器（无状态命名空间，ManifestLoader.kt:30）。
pub struct ManifestLoader;

impl ManifestLoader {
    /// 把若干 Manifest 装成一张冻结快照（ManifestLoader.kt:41）。
    ///
    /// `manifests` 按链接序排列；重复 packageId 或声明冲突由核心整包拒绝。
    /// `on_commit` 只在成功提交后触发一次（透传给 registry）。
    pub fn load(
        manifests: &[ManifestSource],
        builtin_variable_names: impl IntoIterator<Item = String>,
        csv_table_capacities: HashMap<String, i32>,
        base_csv_keywords: HashMap<String, HashMap<String, i32>>,
        on_commit: Option<Box<dyn Fn(&DeclarationSnapshot)>>,
    ) -> Result<DeclarationSnapshot, ManifestLoadError> {
        // 阶段一：全部解码。任一坏档在此整体抛出，registry 尚未构造（不半装）。
        let mut decoded: Vec<(String, ModuleDescriptor)> = Vec::with_capacity(manifests.len());
        for src in manifests {
            let descriptor = crate::manifest_codec::ManifestCodec::decode(&src.bytes)
                .map_err(ManifestLoadError::Decode)?;
            decoded.push((src.name.clone(), descriptor));
        }
        Self::load_descriptors(
            decoded,
            builtin_variable_names,
            csv_table_capacities,
            base_csv_keywords,
            on_commit,
        )
    }

    /// 已解码描述符的装载入口（ManifestLoader.kt:72）：跳过字节流解码，其余与 [`Self::load`] 同事务。
    ///
    /// 装配器为第一步已解码过一次时直传结果，全链只剩一次解码；fail-closed 时点与报错一致。
    pub fn load_descriptors(
        descriptors: Vec<(String, ModuleDescriptor)>,
        builtin_variable_names: impl IntoIterator<Item = String>,
        csv_table_capacities: HashMap<String, i32>,
        base_csv_keywords: HashMap<String, HashMap<String, i32>>,
        on_commit: Option<Box<dyn Fn(&DeclarationSnapshot)>>,
    ) -> Result<DeclarationSnapshot, ManifestLoadError> {
        // 阶段二：唯一的生产构造点。
        let mut registry = DeclarationRegistry::new(
            builtin_variable_names,
            csv_table_capacities,
            base_csv_keywords,
            on_commit,
        );
        for (name, descriptor) in descriptors {
            registry.add_package(descriptor, name).map_err(ManifestLoadError::Registry)?;
        }
        // 阶段三：原子提交并冻结；冲突在此整包拒绝。clone 出 owned 快照（registry 为局部变量）。
        let snapshot = registry.freeze().map_err(ManifestLoadError::Conflict)?.clone();
        Ok(snapshot)
    }
}
