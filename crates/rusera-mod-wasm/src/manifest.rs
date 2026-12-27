//! Mod manifest（JSON）解析、校验与依赖拓扑排序。
//!
//! manifest 是唯一声明 guest 权限/配额/依赖/状态 schema 的地方；guest 在 ABI 上
//! 无法自授权。未知字段、未知能力、非法版本、ABI 不匹配都在装载前拒绝。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use rusera_mod_sdk::abi::{ABI_VERSION, ALL_CAPABILITIES, MAX_HOOK_NAME_BYTES};
use rusera_mod_sdk::commands::MAX_COMMANDS_ABSOLUTE;
use serde::Deserialize;

/// 未在 manifest 里写 `limits` 时的默认单次调用 fuel。
pub const DEFAULT_FUEL_PER_CALL: u64 = 10_000_000;
/// 默认线性内存配额（4 MiB）。
pub const DEFAULT_MEMORY_BYTES: usize = 4 * 1024 * 1024;
/// 默认每次提交的命令条数上限。
pub const DEFAULT_MAX_COMMANDS_PER_FLUSH: usize = 256;
/// 宿主愿意为单次调用支付的最大 fuel。manifest 只能收紧，不能自报无限配额。
pub const MAX_FUEL_PER_CALL: u64 = 1_000_000_000;
/// 单实例线性内存的宿主硬上限（64 MiB）。manifest 只能在此之下分配预算。
pub const MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;

/// 语义化版本 `major.minor.patch`（严格三段十进制）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub fn parse(s: &str) -> Result<Self, ManifestError> {
        let bad = || ManifestError::BadVersion(s.to_string());
        let mut it = s.split('.');
        let major = it.next().ok_or_else(bad)?.parse::<u32>().map_err(|_| bad())?;
        let minor = it.next().ok_or_else(bad)?.parse::<u32>().map_err(|_| bad())?;
        let patch = it.next().ok_or_else(bad)?.parse::<u32>().map_err(|_| bad())?;
        if it.next().is_some() {
            return Err(bad());
        }
        Ok(Self {
            major,
            minor,
            patch,
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// 某 mod 对另一 mod 的最小版本要求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub id: String,
    pub min_version: Version,
}

/// 每个 mod 的配额（宿主强制执行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub fuel_per_call: u64,
    pub memory_bytes: usize,
    pub max_commands_per_flush: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel_per_call: DEFAULT_FUEL_PER_CALL,
            memory_bytes: DEFAULT_MEMORY_BYTES,
            max_commands_per_flush: DEFAULT_MAX_COMMANDS_PER_FLUSH,
        }
    }
}

/// 校验通过后的 manifest。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub id: String,
    pub version: Version,
    pub abi_version: u32,
    pub state_schema: u16,
    pub capabilities: BTreeSet<String>,
    pub hooks: Vec<String>,
    pub dependencies: Vec<Dependency>,
    pub limits: Limits,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    id: String,
    version: String,
    abi_version: u32,
    state_schema: u16,
    #[serde(default)]
    capabilities: Vec<String>,
    hooks: Vec<String>,
    #[serde(default)]
    dependencies: Vec<RawDependency>,
    #[serde(default)]
    limits: RawLimits,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDependency {
    id: String,
    min_version: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLimits {
    #[serde(default = "d_fuel")]
    fuel_per_call: u64,
    #[serde(default = "d_mem")]
    memory_bytes: usize,
    #[serde(default = "d_cmds")]
    max_commands_per_flush: usize,
}

impl Default for RawLimits {
    fn default() -> Self {
        Self {
            fuel_per_call: d_fuel(),
            memory_bytes: d_mem(),
            max_commands_per_flush: d_cmds(),
        }
    }
}

fn d_fuel() -> u64 {
    DEFAULT_FUEL_PER_CALL
}
fn d_mem() -> usize {
    DEFAULT_MEMORY_BYTES
}
fn d_cmds() -> usize {
    DEFAULT_MAX_COMMANDS_PER_FLUSH
}

/// manifest 解析/校验错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    Json(String),
    BadId(String),
    BadVersion(String),
    UnsupportedAbi { found: u32, supported: u32 },
    BadStateSchema(u16),
    UnknownCapability(String),
    BadHookName(String),
    DuplicateHook(String),
    SelfDependency(String),
    DuplicateDependency(String),
    BadLimits(&'static str),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::Json(e) => write!(f, "manifest json: {e}"),
            ManifestError::BadId(id) => write!(f, "manifest: invalid mod id {id:?}"),
            ManifestError::BadVersion(v) => write!(f, "manifest: invalid version {v:?}"),
            ManifestError::UnsupportedAbi { found, supported } => write!(
                f,
                "manifest: abi_version {found} unsupported (host supports {supported})"
            ),
            ManifestError::BadStateSchema(s) => {
                write!(f, "manifest: state_schema {s} must be >= 1")
            }
            ManifestError::UnknownCapability(c) => {
                write!(f, "manifest: unknown capability {c:?}")
            }
            ManifestError::BadHookName(h) => write!(f, "manifest: invalid hook name {h:?}"),
            ManifestError::DuplicateHook(h) => write!(f, "manifest: duplicate hook {h:?}"),
            ManifestError::SelfDependency(id) => {
                write!(f, "manifest: mod {id:?} depends on itself")
            }
            ManifestError::DuplicateDependency(id) => {
                write!(f, "manifest: duplicate dependency on {id:?}")
            }
            ManifestError::BadLimits(what) => write!(f, "manifest: invalid limit {what}"),
        }
    }
}

impl std::error::Error for ManifestError {}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
}

impl Manifest {
    /// 从 JSON 文本解析并校验；任何不符合规则都返回 [`ManifestError`]。
    pub fn parse(json: &str) -> Result<Self, ManifestError> {
        let raw: RawManifest =
            serde_json::from_str(json).map_err(|e| ManifestError::Json(e.to_string()))?;
        if !valid_name(&raw.id) {
            return Err(ManifestError::BadId(raw.id));
        }
        let version = Version::parse(&raw.version)?;
        if raw.abi_version != ABI_VERSION {
            return Err(ManifestError::UnsupportedAbi {
                found: raw.abi_version,
                supported: ABI_VERSION,
            });
        }
        if raw.state_schema == 0 {
            return Err(ManifestError::BadStateSchema(raw.state_schema));
        }
        let mut capabilities = BTreeSet::new();
        for c in raw.capabilities {
            if !ALL_CAPABILITIES.contains(&c.as_str()) {
                return Err(ManifestError::UnknownCapability(c));
            }
            capabilities.insert(c);
        }
        let mut hooks = Vec::with_capacity(raw.hooks.len());
        let mut seen_hooks = BTreeSet::new();
        for h in raw.hooks {
            if !valid_name(&h) || h.len() > MAX_HOOK_NAME_BYTES {
                return Err(ManifestError::BadHookName(h));
            }
            if !seen_hooks.insert(h.clone()) {
                return Err(ManifestError::DuplicateHook(h));
            }
            hooks.push(h);
        }
        let mut dependencies = Vec::with_capacity(raw.dependencies.len());
        let mut seen_deps = BTreeSet::new();
        for d in raw.dependencies {
            if !valid_name(&d.id) {
                return Err(ManifestError::BadId(d.id));
            }
            if d.id == raw.id {
                return Err(ManifestError::SelfDependency(d.id));
            }
            if !seen_deps.insert(d.id.clone()) {
                return Err(ManifestError::DuplicateDependency(d.id));
            }
            let min_version = Version::parse(&d.min_version)?;
            dependencies.push(Dependency {
                id: d.id,
                min_version,
            });
        }
        let limits = Limits {
            fuel_per_call: raw.limits.fuel_per_call,
            memory_bytes: raw.limits.memory_bytes,
            max_commands_per_flush: raw.limits.max_commands_per_flush,
        };
        if limits.fuel_per_call == 0 || limits.fuel_per_call > MAX_FUEL_PER_CALL {
            return Err(ManifestError::BadLimits("fuel_per_call"));
        }
        if limits.memory_bytes < 64 * 1024 || limits.memory_bytes > MAX_MEMORY_BYTES {
            return Err(ManifestError::BadLimits("memory_bytes"));
        }
        if limits.max_commands_per_flush == 0
            || limits.max_commands_per_flush > MAX_COMMANDS_ABSOLUTE
        {
            return Err(ManifestError::BadLimits("max_commands_per_flush"));
        }
        Ok(Self {
            id: raw.id,
            version,
            abi_version: raw.abi_version,
            state_schema: raw.state_schema,
            capabilities,
            hooks,
            dependencies,
            limits,
        })
    }

    pub fn has_hook(&self, hook: &str) -> bool {
        self.hooks.iter().any(|h| h == hook)
    }

    pub fn has_capability(&self, cap: &str) -> bool {
        self.capabilities.contains(cap)
    }
}

/// 依赖图错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadOrderError {
    DuplicateId(String),
    MissingDependency { mod_id: String, dependency: String },
    Cycle(Vec<String>),
}

impl fmt::Display for LoadOrderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadOrderError::DuplicateId(id) => write!(f, "duplicate mod id {id:?}"),
            LoadOrderError::MissingDependency { mod_id, dependency } => {
                write!(f, "mod {mod_id:?} requires missing dependency {dependency:?}")
            }
            LoadOrderError::Cycle(ids) => write!(f, "dependency cycle among {ids:?}"),
        }
    }
}

impl std::error::Error for LoadOrderError {}

/// 计算确定性加载顺序：依赖先于依赖者；同层就绪节点按 id 字典序（BTreeSet）。
///
/// 返回的是 mod id 顺序；缺失依赖/重复 id/环都报错。
pub fn plan_load_order(manifests: &[Manifest]) -> Result<Vec<String>, LoadOrderError> {
    let mut indegree: BTreeMap<&str, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for m in manifests {
        if indegree.insert(&m.id, 0).is_some() {
            return Err(LoadOrderError::DuplicateId(m.id.clone()));
        }
    }
    for m in manifests {
        for d in &m.dependencies {
            let dep_known = indegree.contains_key(d.id.as_str());
            if !dep_known {
                return Err(LoadOrderError::MissingDependency {
                    mod_id: m.id.clone(),
                    dependency: d.id.clone(),
                });
            }
            dependents.entry(&d.id).or_default().push(&m.id);
            *indegree.get_mut(m.id.as_str()).expect("inserted above") += 1;
        }
    }
    let mut ready: BTreeSet<&str> = indegree
        .iter()
        .filter(|(_, &deg)| deg == 0)
        .map(|(&id, _)| id)
        .collect();
    let mut order = Vec::with_capacity(manifests.len());
    while let Some(id) = ready.pop_first() {
        order.push(id.to_string());
        if let Some(deps) = dependents.get(id) {
            for &dep in deps {
                let deg = indegree.get_mut(dep).expect("dependent exists");
                *deg -= 1;
                if *deg == 0 {
                    ready.insert(dep);
                }
            }
        }
    }
    if order.len() != manifests.len() {
        // 入度仍大于 0 还可能只是「依赖了环」的下游节点；错误里只报告真正位于
        // 有向环上的节点。剩余图很小，逐节点做一次有界可达性检查，结果按 id 排序。
        let residual: BTreeSet<&str> = indegree
            .iter()
            .filter(|(_, &deg)| deg > 0)
            .map(|(&id, _)| id)
            .collect();
        let mut cycle = Vec::new();
        for &start in &residual {
            let mut stack: Vec<&str> = dependents
                .get(start)
                .into_iter()
                .flatten()
                .copied()
                .filter(|id| residual.contains(id))
                .collect();
            let mut seen = BTreeSet::new();
            let mut on_cycle = false;
            while let Some(node) = stack.pop() {
                if node == start {
                    on_cycle = true;
                    break;
                }
                if !seen.insert(node) {
                    continue;
                }
                if let Some(next) = dependents.get(node) {
                    stack.extend(next.iter().copied().filter(|id| residual.contains(id)));
                }
            }
            if on_cycle {
                cycle.push(start.to_string());
            }
        }
        return Err(LoadOrderError::Cycle(cycle));
    }
    Ok(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn manifest_json(id: &str, deps: &[(&str, &str)]) -> String {
        let deps_json: Vec<String> = deps
            .iter()
            .map(|(id, v)| format!(r#"{{"id":"{id}","min_version":"{v}"}}"#))
            .collect();
        format!(
            r#"{{
              "id": "{id}",
              "version": "1.0.0",
              "abi_version": 1,
              "state_schema": 1,
              "capabilities": ["log", "console.write"],
              "hooks": ["ping"],
              "dependencies": [{}],
              "limits": {{"fuel_per_call": 100000, "memory_bytes": 262144, "max_commands_per_flush": 16}}
            }}"#,
            deps_json.join(",")
        )
    }

    pub(crate) fn m(id: &str, deps: &[(&str, &str)]) -> Manifest {
        Manifest::parse(&manifest_json(id, deps)).unwrap()
    }

    #[test]
    fn parse_manifest_valid_and_defaults() {
        let json = r#"{
          "id": "hello.guest", "version": "2.3.4", "abi_version": 1, "state_schema": 2,
          "capabilities": ["log", "var.read"], "hooks": ["ping", "greet"]
        }"#;
        let mm = Manifest::parse(json).unwrap();
        assert_eq!(mm.id, "hello.guest");
        assert_eq!(mm.version, Version { major: 2, minor: 3, patch: 4 });
        assert_eq!(mm.state_schema, 2);
        assert!(mm.has_capability("var.read"));
        assert!(!mm.has_capability("var.write"));
        assert!(mm.has_hook("greet"));
        assert_eq!(mm.limits, Limits::default());
        assert_eq!(mm.dependencies, vec![]);
    }

    #[test]
    fn parse_manifest_rejects_unknown_field_capability_abi_and_bad_fields() {
        let base = manifest_json("hello.guest", &[]);
        // 未知字段
        let with_extra = base.replace(r#""hooks""#, r#""extra_field": 1, "hooks""#);
        assert!(matches!(Manifest::parse(&with_extra), Err(ManifestError::Json(_))));
        // 未知能力
        let bad_cap = base.replace(r#""console.write""#, r#""console.write", "fs.write""#);
        assert_eq!(
            Manifest::parse(&bad_cap),
            Err(ManifestError::UnknownCapability("fs.write".into()))
        );
        // ABI 不支持
        let bad_abi = base.replace(r#""abi_version": 1"#, r#""abi_version": 2"#);
        assert_eq!(
            Manifest::parse(&bad_abi),
            Err(ManifestError::UnsupportedAbi { found: 2, supported: 1 })
        );
        // 坏版本
        let bad_ver = base.replace(r#""version": "1.0.0""#, r#""version": "1.0""#);
        assert!(matches!(Manifest::parse(&bad_ver), Err(ManifestError::BadVersion(_))));
        // state_schema = 0
        let bad_schema = base.replace(r#""state_schema": 1"#, r#""state_schema": 0"#);
        assert_eq!(Manifest::parse(&bad_schema), Err(ManifestError::BadStateSchema(0)));
        // 重复 hook
        let dup_hook = base.replace(r#""hooks": ["ping"]"#, r#""hooks": ["ping", "ping"]"#);
        assert_eq!(Manifest::parse(&dup_hook), Err(ManifestError::DuplicateHook("ping".into())));
        // 坏 id
        let bad_id = base.replace(r#""id": "hello.guest""#, r#""id": "bad id""#);
        assert!(matches!(Manifest::parse(&bad_id), Err(ManifestError::BadId(_))));
        // 零 fuel
        let zero_fuel = base.replace(r#""fuel_per_call": 100000"#, r#""fuel_per_call": 0"#);
        assert_eq!(Manifest::parse(&zero_fuel), Err(ManifestError::BadLimits("fuel_per_call")));
        // 过小内存
        let tiny_mem = base.replace(r#""memory_bytes": 262144"#, r#""memory_bytes": 1024"#);
        assert_eq!(Manifest::parse(&tiny_mem), Err(ManifestError::BadLimits("memory_bytes")));
    }

    #[test]
    fn parse_manifest_rejects_self_and_duplicate_dependency() {
        let self_dep = manifest_json("hello.guest", &[("hello.guest", "1.0.0")]);
        assert_eq!(
            Manifest::parse(&self_dep),
            Err(ManifestError::SelfDependency("hello.guest".into()))
        );
        let dup = manifest_json("hello.guest", &[("base", "1.0.0"), ("base", "1.0.0")]);
        assert_eq!(
            Manifest::parse(&dup),
            Err(ManifestError::DuplicateDependency("base".into()))
        );
    }

    #[test]
    fn load_order_places_dependencies_first_and_is_deterministic() {
        let a = m("a-child", &[("z-base", "1.0.0")]);
        let b = m("z-base", &[]);
        let c = m("m-other", &[]);
        let order = plan_load_order(&[a.clone(), b, c]).unwrap();
        assert_eq!(order, vec!["m-other", "z-base", "a-child"]);
        // 输入顺序不影响结果
        let order2 = plan_load_order(&[m("m-other", &[]), m("z-base", &[]), a]).unwrap();
        assert_eq!(order, order2);
    }

    #[test]
    fn load_order_reports_cycle_missing_and_duplicate() {
        let a = m("a", &[("b", "1.0.0")]);
        let b = m("b", &[("a", "1.0.0")]);
        assert_eq!(plan_load_order(&[a, b]), Err(LoadOrderError::Cycle(vec!["a".into(), "b".into()])));

        let x = m("x", &[("missing", "1.0.0")]);
        assert_eq!(
            plan_load_order(&[x]),
            Err(LoadOrderError::MissingDependency { mod_id: "x".into(), dependency: "missing".into() })
        );

        let dup = vec![m("x", &[]), m("x", &[])];
        assert_eq!(plan_load_order(&dup), Err(LoadOrderError::DuplicateId("x".into())));
    }

    #[test]
    fn version_parse_and_order() {
        assert!(Version::parse("1.2.3").unwrap() < Version::parse("1.10.0").unwrap());
        assert!(Version::parse("1.2").is_err());
        assert!(Version::parse("1.2.3.4").is_err());
        assert!(Version::parse("a.b.c").is_err());
    }

    #[test]
    fn manifest_cannot_self_authorize_unbounded_quotas() {
        let base = manifest_json("hello.guest", &[]);
        for (from, to) in [
            ("100000", u64::MAX.to_string()),
            ("262144", usize::MAX.to_string()),
        ] {
            let json = base.replace(from, &to);
            assert!(matches!(Manifest::parse(&json), Err(ManifestError::BadLimits(_))));
        }
        let over_fuel = base.replace("100000", &(MAX_FUEL_PER_CALL + 1).to_string());
        assert_eq!(
            Manifest::parse(&over_fuel),
            Err(ManifestError::BadLimits("fuel_per_call"))
        );
        let over_mem = base.replace("262144", &(MAX_MEMORY_BYTES + 1).to_string());
        assert_eq!(
            Manifest::parse(&over_mem),
            Err(ManifestError::BadLimits("memory_bytes"))
        );
    }

    #[test]
    fn cycle_report_excludes_downstream_dependents() {
        let a = m("a", &[("b", "1.0.0")]);
        let b = m("b", &[("a", "1.0.0")]);
        let downstream = m("c", &[("a", "1.0.0")]);
        assert_eq!(
            plan_load_order(&[downstream, a, b]),
            Err(LoadOrderError::Cycle(vec!["a".into(), "b".into()]))
        );
    }
}
