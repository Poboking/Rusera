//! Kotlin→Rust 移植：`mod/ModServiceRegistryImpl.kt:25`（会话级服务注册表，RT2 P1 引擎侧半边）。
//!
//! 一个会话一份，由 `ModRuntimeHost.services` 持有；每个 `ModContextImpl` 装载时经
//! `adoptServices` 换成「本包身份 + 这一份表」的薄适配器。查找方与发布方必须落在同一份表上才可能跨 mod 命中。
//!
//! Rust 适配：Kotlin `KClass<*>` 类型键 → `std::any::TypeId`；服务对象以 `Box<dyn Any + Send + Sync>`
//! 存储，`find::<T>()` 按 TypeId 下转。同包同类型重复发布 = 就地替换（幂等）；多包发布同类型 =
//! [`ServiceRegistryError::MultiplePublishers`] 点名双方（不静默取先注册）；撤销面 `revoke_package`
//! 只对宿主开放，作者面经 [`PackageServiceRegistry`] 且 `publish` 校验 owner 必须等于本包。
//!
//! 锚：`ModServiceRegistryImpl.kt:25`（impl）、`:34` publish、`:52` find、`:62` owners、`:65` publishedTypes、
//! `:68` publishedCountOf、`:84` revokePackage、`:100` forPackage、`:126` PackageServiceRegistry、
//! `:155` adoptServices（随 ModContextImpl 波次接线）、`:166` FailClosedServices。

use std::any::{Any, TypeId};
use std::collections::HashMap;

/// 服务注册表错误（fail-closed；不返回静默空表/不冒名发布）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceRegistryError {
    /// 发布 owner（packageId）为空。
    EmptyOwner,
    /// 作者面适配器冒名发布：owner 与本包 packageId 不符。
    OwnerMismatch { expected: String, actual: String },
    /// 同一类型被多个 mod 发布（同类型只许一个发布方）。
    MultiplePublishers { type_name: String, owners: Vec<String> },
    /// 作者面在宿主 adopt 之前被使用（FailClosedServices 顶位）。
    NotAssembled { package_id: String },
}

impl std::fmt::Display for ServiceRegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServiceRegistryError::EmptyOwner => write!(f, "服务发布的 owner（packageId）不得为空"),
            ServiceRegistryError::OwnerMismatch { expected, actual } => write!(
                f,
                "服务发布 owner 必须是本包 packageId（本包 {expected}，实际传入 {actual}）：不允许冒名发布"
            ),
            ServiceRegistryError::MultiplePublishers { type_name, owners } => write!(
                f,
                "服务类型 {type_name} 被多个 mod 发布（{}）：同类型只许一个发布方，请改掉其中一个的发布或经 Manifest loadAfter 消解装载顺序",
                owners.join("、")
            ),
            ServiceRegistryError::NotAssembled { package_id } => write!(
                f,
                "服务注册面未装配（{package_id}）：宿主应在 onLoad 之前注入会话级 ModServiceRegistry"
            ),
        }
    }
}

impl std::error::Error for ServiceRegistryError {}

/// 单条发布记录：哪个包发的、发了什么对象（`ModServiceRegistryImpl.kt:28` Entry）。
pub struct ServiceEntry {
    pub owner: String,
    pub service: Box<dyn Any + Send + Sync>,
}

/// 会话级服务注册表（`ModServiceRegistryImpl.kt:25`）。
pub struct ModServiceRegistryImpl {
    /// 接口类型 → 该类型的发布记录（同包同类型已就地替换，故每类型 owner 唯一）。
    by_type: HashMap<TypeId, Vec<ServiceEntry>>,
    /// 类型键 → 首次发布时的 `type_name`（`published_types` 字符串口径，对应 JVM Class.name）。
    type_names: HashMap<TypeId, String>,
    /// 首次发布序（LinkedHashMap 口径；撤销最后一条时同步摘除）。
    order: Vec<TypeId>,
}

impl Default for ModServiceRegistryImpl {
    fn default() -> Self {
        Self::new()
    }
}

impl ModServiceRegistryImpl {
    pub fn new() -> Self {
        Self { by_type: HashMap::new(), type_names: HashMap::new(), order: Vec::new() }
    }

    /// 发布 `owner` 包的服务；同包同类型重复发布 = 替换旧绑定（幂等重注册）（`:34`）。
    pub fn publish<T: Any + Send + Sync>(
        &mut self,
        service: T,
        owner: &str,
    ) -> Result<(), ServiceRegistryError> {
        if owner.is_empty() {
            return Err(ServiceRegistryError::EmptyOwner);
        }
        let tid = TypeId::of::<T>();
        let type_name = std::any::type_name::<T>().to_string();
        let entries = self.by_type.entry(tid).or_default();
        if let Some(idx) = entries.iter().position(|e| e.owner == owner) {
            entries[idx].service = Box::new(service);
        } else {
            entries.push(ServiceEntry { owner: owner.to_string(), service: Box::new(service) });
            if !self.type_names.contains_key(&tid) {
                self.type_names.insert(tid, type_name);
                self.order.push(tid);
            }
        }
        Ok(())
    }

    /// 按接口类型查找（`:52`）。无人发布 ⇒ `Ok(None)`；多包发布 ⇒ `Err(MultiplePublishers)`。
    pub fn find<T: Any + Send + Sync>(&self) -> Result<Option<&T>, ServiceRegistryError> {
        let tid = TypeId::of::<T>();
        let Some(entries) = self.by_type.get(&tid) else {
            return Ok(None);
        };
        if entries.len() > 1 {
            let owners = entries.iter().map(|e| e.owner.clone()).collect();
            let type_name = self
                .type_names
                .get(&tid)
                .cloned()
                .unwrap_or_else(|| std::any::type_name::<T>().to_string());
            return Err(ServiceRegistryError::MultiplePublishers { type_name, owners });
        }
        Ok(entries[0].service.downcast_ref::<T>())
    }

    /// 该类型的发布方 packageId（按发布序）；无人发布返回空表（`:62`）。
    pub fn owners<T: Any + Send + Sync>(&self) -> Vec<String> {
        let tid = TypeId::of::<T>();
        self.by_type
            .get(&tid)
            .map(|entries| entries.iter().map(|e| e.owner.clone()).collect())
            .unwrap_or_default()
    }

    /// 已发布类型的全限定名集合（按首次发布序）（`:65`）。
    pub fn published_types(&self) -> Vec<String> {
        self.order.iter().filter_map(|tid| self.type_names.get(tid).cloned()).collect()
    }

    /// 诊断只读：本包已发布的服务条数（同类型替换不增条；未知包 0）（`:68`）。
    pub fn published_count_of(&self, package_id: &str) -> usize {
        self.by_type
            .values()
            .flat_map(|entries| entries.iter())
            .filter(|e| e.owner == package_id)
            .count()
    }

    /// 撤销 `package_id` 发布的全部服务（卸载/安装失败回滚/读档拒载）（`:84`）。
    /// 幂等；类型下最后一条被摘掉时连类型键一起清掉（`published_types` 不留空壳）。
    pub fn revoke_package(&mut self, package_id: &str) {
        let mut emptied = Vec::new();
        for (tid, entries) in self.by_type.iter_mut() {
            entries.retain(|e| e.owner != package_id);
            if entries.is_empty() {
                emptied.push(*tid);
            }
        }
        for tid in emptied {
            self.by_type.remove(&tid);
            self.type_names.remove(&tid);
            self.order.retain(|t| *t != tid);
        }
    }

    /// 「共享表 + 本包身份」的作者面适配器（`:100`；生产 `ModContextImpl.adoptServices` 用同一构造）。
    pub fn for_package(&mut self, package_id: &str) -> PackageServiceRegistry<'_> {
        PackageServiceRegistry { registry: self, package_id: package_id.to_string() }
    }
}

/// 作者面服务注册表 trait（Kotlin `ModServiceRegistry` 的 Rust 映射）。
pub trait ModServiceRegistry {
    fn publish<T: Any + Send + Sync>(
        &mut self,
        service: T,
        owner: &str,
    ) -> Result<(), ServiceRegistryError>;
    fn find<T: Any + Send + Sync>(&self) -> Result<Option<&T>, ServiceRegistryError>;
    fn owners<T: Any + Send + Sync>(&self) -> Result<Vec<String>, ServiceRegistryError>;
    fn published_types(&self) -> Result<Vec<String>, ServiceRegistryError>;
}

/// 作者面 [`ModServiceRegistryImpl`] 的薄适配器（`ModServiceRegistryImpl.kt:126`）。
pub struct PackageServiceRegistry<'a> {
    registry: &'a mut ModServiceRegistryImpl,
    package_id: String,
}

impl<'a> ModServiceRegistry for PackageServiceRegistry<'a> {
    fn publish<T: Any + Send + Sync>(
        &mut self,
        service: T,
        owner: &str,
    ) -> Result<(), ServiceRegistryError> {
        if owner != self.package_id {
            return Err(ServiceRegistryError::OwnerMismatch {
                expected: self.package_id.clone(),
                actual: owner.to_string(),
            });
        }
        self.registry.publish(service, &self.package_id)
    }

    fn find<T: Any + Send + Sync>(&self) -> Result<Option<&T>, ServiceRegistryError> {
        self.registry.find::<T>()
    }

    fn owners<T: Any + Send + Sync>(&self) -> Result<Vec<String>, ServiceRegistryError> {
        Ok(self.registry.owners::<T>())
    }

    fn published_types(&self) -> Result<Vec<String>, ServiceRegistryError> {
        Ok(self.registry.published_types())
    }
}

/// 未装配服务注册面的显式 fail-closed 桩（`ModServiceRegistryImpl.kt:166`）。
pub struct FailClosedServices {
    package_id: String,
}

impl FailClosedServices {
    pub fn new(package_id: impl Into<String>) -> Self {
        Self { package_id: package_id.into() }
    }
}

impl ModServiceRegistry for FailClosedServices {
    fn publish<T: Any + Send + Sync>(
        &mut self,
        _service: T,
        _owner: &str,
    ) -> Result<(), ServiceRegistryError> {
        Err(ServiceRegistryError::NotAssembled { package_id: self.package_id.clone() })
    }

    fn find<T: Any + Send + Sync>(&self) -> Result<Option<&T>, ServiceRegistryError> {
        Err(ServiceRegistryError::NotAssembled { package_id: self.package_id.clone() })
    }

    fn owners<T: Any + Send + Sync>(&self) -> Result<Vec<String>, ServiceRegistryError> {
        Err(ServiceRegistryError::NotAssembled { package_id: self.package_id.clone() })
    }

    fn published_types(&self) -> Result<Vec<String>, ServiceRegistryError> {
        Err(ServiceRegistryError::NotAssembled { package_id: self.package_id.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Svc(u32);

    #[test]
    fn publish_replace_find_and_owners() {
        let mut reg = ModServiceRegistryImpl::new();
        reg.publish(Svc(1), "pkg.a").unwrap();
        reg.publish(Svc(2), "pkg.a").unwrap(); // 同包同类型替换
        assert_eq!(reg.published_count_of("pkg.a"), 1);
        assert_eq!(reg.owners::<Svc>(), vec!["pkg.a"]);
        let found = reg.find::<Svc>().unwrap().unwrap();
        assert_eq!(found, &Svc(2));
        assert_eq!(reg.published_types(), vec![std::any::type_name::<Svc>().to_string()]);
    }

    #[test]
    fn multiple_publishers_conflict_then_revoke() {
        let mut reg = ModServiceRegistryImpl::new();
        reg.publish(Svc(1), "pkg.a").unwrap();
        reg.publish(Svc(2), "pkg.b").unwrap();
        let err = reg.find::<Svc>().unwrap_err();
        match err {
            ServiceRegistryError::MultiplePublishers { owners, .. } => {
                assert_eq!(owners, vec!["pkg.a", "pkg.b"]);
            }
            other => panic!("期望 MultiplePublishers，实际 {other:?}"),
        }
        reg.revoke_package("pkg.a");
        assert_eq!(reg.owners::<Svc>(), vec!["pkg.b"]);
        assert_eq!(reg.find::<Svc>().unwrap().unwrap(), &Svc(2));
        reg.revoke_package("pkg.b");
        assert!(reg.published_types().is_empty(), "最后一条摘除后不留空壳类型键");
    }

    #[test]
    fn package_adapter_owner_gate_and_fail_closed() {
        let mut reg = ModServiceRegistryImpl::new();
        {
            let mut adapter = reg.for_package("pkg1");
            let err = adapter.publish(Svc(1), "pkg2").unwrap_err();
            assert!(matches!(err, ServiceRegistryError::OwnerMismatch { .. }));
            adapter.publish(Svc(7), "pkg1").unwrap();
            assert_eq!(adapter.find::<Svc>().unwrap().unwrap(), &Svc(7));
        }
        let fail = FailClosedServices::new("pkg1");
        assert!(matches!(fail.find::<Svc>(), Err(ServiceRegistryError::NotAssembled { .. })));
        assert!(matches!(fail.published_types(), Err(ServiceRegistryError::NotAssembled { .. })));
    }
}
