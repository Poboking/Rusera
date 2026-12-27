//! 程序级 LSC 候选装配（移植 `core/patch/LinkCandidateAssembler.kt`）。
//!
//! 链接器把 base 的函数元数据 + 各模块的函数元数据合成候选列表，喂给 kernel
//! `SymbolCatalog.build`（Rust 侧在 `rusera-vm-ir::symbol_catalog`）。crate 已依赖 ir，
//! 但装配面仍以本文件最小 DTO/trait 隔离 kernel
//! `SymbolCandidate` / `FuncMeta`；runtime 装配层负责把 `rusera_vm_ir::FuncMeta`
//! 映射进 [`CandidateMeta`]。
//!
//! 语义锚（Kotlin 权威源，只读）：
//! - 窗口稠密、base 恒第 0：`LinkCandidateAssembler.kt:36-45`（functionStarts）；
//! - 模块内 0 基下标改写绝对下标 + 覆盖声明/签名装配：`:63-107`（assemble）；
//! - base 候选不改写、declaredOverride 恒 false：`:119-130`（baseCandidates）。
//!
//! 候选列表序 = base 在前 + 模块按链接序，这是 LSC 胜者链/super 链方向的物理来源。

/// 候选函数元数据的最小 Rust 投影（对齐 Kotlin `core/proc/FuncMeta.kt` 消费面）。
///
/// 字段只保留链接候选装配实际读取的部分；kernel 完整 `FuncMeta`（含 arity/参数名/
/// 标签等）在 `rusera-vm-ir::image::FuncMeta`，由 runtime 桥接层转换。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateMeta {
    /// 合并后 Program 的物理下标（base 原值；模块候选由装配器改写为绝对下标）。
    pub index: i32,
    /// 大写归一键（FuncMeta 构造契约：key 已 IGNORE CASE 归一）。
    pub key: String,
    /// 原文函数名（栈可读 / 诊断用）。
    pub name: String,
    /// 装载序号（事件同桶内按它升序执行）；链接形态随 index 一起改写。
    pub def_index: i32,
    /// 合成 position 标记（如缺名残桩 `·missing-stub·`；普通函数为空串）。
    pub position: String,
    /// 是否事件标签（`isEventLabelName` 口径；事件不参与覆盖、进 events 一对多视图）。
    pub is_event: bool,
    /// 是否 `#FUNCTION` 方法族（v1 不开放覆盖但同走胜者解析）。
    pub is_method: bool,
    /// 事件 `#ONLY` 旗标（非事件恒 false）。
    pub is_only: bool,
    /// 事件 `#PRI` 旗标。
    pub is_pri: bool,
    /// 事件 `#LATER` 旗标。
    pub is_later: bool,
    /// 事件 `#SINGLE` 旗标。
    pub is_single: bool,
}

impl CandidateMeta {
    pub fn new(index: i32, key: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            index,
            key: key.into(),
            name: name.into(),
            def_index: index,
            position: String::new(),
            is_event: false,
            is_method: false,
            is_only: false,
            is_pri: false,
            is_later: false,
            is_single: false,
        }
    }

    pub fn with_def_index(mut self, def_index: i32) -> Self {
        self.def_index = def_index;
        self
    }

    pub fn with_position(mut self, position: impl Into<String>) -> Self {
        self.position = position.into();
        self
    }

    pub fn as_event(mut self) -> Self {
        self.is_event = true;
        self
    }

    pub fn as_method(mut self) -> Self {
        self.is_method = true;
        self
    }

    /// 投影事件四桶旗标（通常由事件分类器/函数元数据注入）。
    pub fn with_event_buckets(mut self, is_only: bool, is_pri: bool, is_later: bool, is_single: bool) -> Self {
        self.is_only = is_only;
        self.is_pri = is_pri;
        self.is_later = is_later;
        self.is_single = is_single;
        self
    }
}

/// LSC 候选（对齐 Kotlin `SymbolCandidate`，`SymbolCatalog.kt:68-81`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolCandidate {
    pub meta: CandidateMeta,
    /// MODERN profile：本候选是否显式声明覆盖同名前实现。
    pub declared_override: bool,
    /// 归属 packageId（base 用 `ModuleLinker.BASE_OWNER_ID` = `·base·`）。
    pub owner_package_id: String,
    /// 完整调用签名指纹（M2-5 导出）；空串 = 未提供，MODERN 覆盖闸 fail-closed 接缝。
    pub signature_hash: String,
}

impl SymbolCandidate {
    pub fn new(meta: CandidateMeta, owner_package_id: impl Into<String>) -> Self {
        Self {
            meta,
            declared_override: false,
            owner_package_id: owner_package_id.into(),
            signature_hash: String::new(),
        }
    }
}

/// 模块候选源（`LinkableModule` 的装配只读面；由 [`crate::linkable_module::LinkableModule`]
/// 与测试夹具实现）。
pub trait ModuleCandidateSource {
    /// Manifest packageId（诊断与归属）。
    fn package_id(&self) -> &str;
    /// 与模块函数表同序同长的元数据（`index` 为模块内 0 基稠密下标）。
    fn functions(&self) -> &[CandidateMeta];
    /// 该键是否在 descriptor 里声明 `OVERWRITE`（`ModuleDescriptor.policyFor(key)`）。
    fn declared_override(&self, key: &str) -> bool;
    /// 完整签名指纹查询；未知键/未导出 = 空串（fail-closed 接缝，不抛异常）。
    fn signature_hash_of(&self, key: &str) -> String;
}

/// 候选装配错误（窗口错位 / 下标病态 / 溢出）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateAssembleError(pub String);

impl std::fmt::Display for CandidateAssembleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
impl std::error::Error for CandidateAssembleError {}

/// 按真实模块函数数计算各模块在绝对函数下标空间的起始下标（base 恒第 0，窗口稠密无空洞）。
///
/// 返回与 `modules` 同长：`starts[0] = base_function_count`，
/// `starts[i+1] = starts[i] + modules[i].functions().len()`。
/// 锚：`LinkCandidateAssembler.kt:36-45`（Kotlin 版按 `List<LinkableModule>` 取 size，
/// 本 Rust 投影经 [`ModuleCandidateSource`] 取函数数）。
pub fn function_starts_for<S: ModuleCandidateSource>(
    base_function_count: usize,
    modules: &[S],
) -> Result<Vec<i32>, CandidateAssembleError> {
    if base_function_count > i32::MAX as usize {
        return Err(CandidateAssembleError(format!(
            "base 函数数 {base_function_count} 超出 i32 窗口域"
        )));
    }
    let mut starts = Vec::with_capacity(modules.len());
    let mut acc = base_function_count as i64;
    for (i, m) in modules.iter().enumerate() {
        let len = i64::try_from(m.functions().len()).map_err(|_| {
            CandidateAssembleError(format!("模块 [{i}] 函数数超出 i64 窗口计数"))
        })?;
        let end = acc.checked_add(len).ok_or_else(|| {
            CandidateAssembleError(format!("模块 [{i}] 函数窗口累加溢出 i64"))
        })?;
        if end > i64::from(i32::MAX) {
            return Err(CandidateAssembleError(format!(
                "模块 [{i}] 函数窗口 [{acc}, {end}) 越 i32 正域"
            )));
        }
        starts.push(acc as i32);
        acc = end;
    }
    Ok(starts)
}

/// 装配模块候选：逐模块按 `starts` 把模块内下标改写为绝对下标。
///
/// fail-closed：模块数与 starts 不同长；start 为负；模块内 `meta.index != i`；
/// 窗口越 i32 正域；相邻窗口重叠。锚：`LinkCandidateAssembler.kt:63-107`。
pub fn assemble<S: ModuleCandidateSource>(
    modules: &[S],
    starts: &[i32],
) -> Result<Vec<SymbolCandidate>, CandidateAssembleError> {
    if modules.len() != starts.len() {
        return Err(CandidateAssembleError(format!(
            "模块数（{}）与起始下标数（{}）不同长——窗口分配必须与模块集一一对应",
            modules.len(),
            starts.len()
        )));
    }
    let total: usize = modules.iter().map(|m| m.functions().len()).sum();
    let mut out = Vec::with_capacity(total);
    for (mi, m) in modules.iter().enumerate() {
        let start = i64::from(starts[mi]);
        if start < 0 {
            return Err(CandidateAssembleError(format!(
                "模块 [{}]（第 {mi} 个）起始下标为负: {start}",
                m.package_id()
            )));
        }
        let fns = m.functions();
        for (i, meta) in fns.iter().enumerate() {
            if meta.index != i as i32 {
                return Err(CandidateAssembleError(format!(
                    "模块 [{}] 的 functions[{i}].index={} 不是模块内 0 基稠密下标（期望 {i}）——先过 LinkableModule.validate",
                    m.package_id(),
                    meta.index
                )));
            }
        }
        let end = start + fns.len() as i64;
        if end > i64::from(i32::MAX) {
            return Err(CandidateAssembleError(format!(
                "模块 [{}]（第 {mi} 个）的窗口 [{start}, {end}) 越 Int 非负域——绝对函数下标空间溢出",
                m.package_id()
            )));
        }
        if mi + 1 < starts.len() && i64::from(starts[mi + 1]) < end {
            let next = modules[mi + 1].package_id();
            return Err(CandidateAssembleError(format!(
                "模块窗口重叠：[{}] 占 [{start}, {end})，下一个模块 [{next}] 起始于 {}",
                m.package_id(),
                starts[mi + 1]
            )));
        }
        for meta in fns {
            let abs = start as i32 + meta.index;
            let mut rewritten = meta.clone();
            rewritten.index = abs;
            rewritten.def_index = abs;
            out.push(SymbolCandidate {
                meta: rewritten,
                declared_override: m.declared_override(&meta.key),
                owner_package_id: m.package_id().to_string(),
                signature_hash: m.signature_hash_of(&meta.key),
            });
        }
    }
    Ok(out)
}

/// 装配 base 候选（不改写下标：base 的 `meta.index` 原值即绝对下标）。
///
/// `declared_override` 恒 false（base 无覆盖声明）；签名查询缺省恒空串，MODERN 下
/// 覆盖 base 函数被签名闸拒绝（fail-closed）。锚：`LinkCandidateAssembler.kt:119-130`。
pub fn base_candidates(
    base_metas: &[CandidateMeta],
    owner_package_id: &str,
    signature_hash_of: &dyn Fn(&str) -> String,
) -> Vec<SymbolCandidate> {
    base_metas
        .iter()
        .map(|meta| SymbolCandidate {
            meta: meta.clone(),
            declared_override: false,
            owner_package_id: owner_package_id.to_string(),
            signature_hash: signature_hash_of(&meta.key),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct MockModule {
        pkg: String,
        fns: Vec<CandidateMeta>,
        overrides: Vec<String>,
        sigs: std::collections::BTreeMap<String, String>,
    }

    impl ModuleCandidateSource for MockModule {
        fn package_id(&self) -> &str {
            &self.pkg
        }
        fn functions(&self) -> &[CandidateMeta] {
            &self.fns
        }
        fn declared_override(&self, key: &str) -> bool {
            self.overrides.iter().any(|k| k == key)
        }
        fn signature_hash_of(&self, key: &str) -> String {
            self.sigs.get(key).cloned().unwrap_or_default()
        }
    }

    #[test]
    fn starts_are_dense_after_base() {
        let m1 = MockModule {
            pkg: "a".into(),
            fns: vec![CandidateMeta::new(0, "A", "a"), CandidateMeta::new(1, "B", "b")],
            overrides: vec![],
            sigs: Default::default(),
        };
        let m2 = MockModule {
            pkg: "b".into(),
            fns: vec![CandidateMeta::new(0, "C", "c")],
            overrides: vec!["C".into()],
            sigs: Default::default(),
        };
        let starts = function_starts_for(10, &[m1, m2.clone()]).unwrap();
        assert_eq!(starts, vec![10, 12]);
        assert!(function_starts_for(i32::MAX as usize, &[m2.clone()]).is_err());
    }

    #[test]
    fn assemble_rewrites_indices_and_flags() {
        let m = MockModule {
            pkg: "mod".into(),
            fns: vec![CandidateMeta::new(0, "FOO", "foo"), CandidateMeta::new(1, "BAR", "bar")],
            overrides: vec!["FOO".into()],
            sigs: [("FOO".to_string(), "sig1".to_string())].into_iter().collect(),
        };
        let out = assemble(&[m], &[5]).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].meta.index, 5);
        assert_eq!(out[0].meta.def_index, 5);
        assert!(out[0].declared_override);
        assert_eq!(out[0].signature_hash, "sig1");
        assert_eq!(out[1].meta.index, 6);
        assert!(!out[1].declared_override);
        assert_eq!(out[1].owner_package_id, "mod");
    }

    #[test]
    fn assemble_rejects_non_dense_index_and_overlap() {
        let bad = MockModule {
            pkg: "x".into(),
            fns: vec![CandidateMeta::new(0, "A", "a"), CandidateMeta::new(3, "B", "b")],
            overrides: vec![],
            sigs: Default::default(),
        };
        assert!(assemble(&[bad], &[0]).is_err());

        let m1 = MockModule {
            pkg: "a".into(),
            fns: vec![CandidateMeta::new(0, "A", "a")],
            overrides: vec![],
            sigs: Default::default(),
        };
        let m2 = MockModule {
            pkg: "b".into(),
            fns: vec![CandidateMeta::new(0, "B", "b")],
            overrides: vec![],
            sigs: Default::default(),
        };
        // m1 窗口 [0,1)，m2 起点 0 = 重叠。
        assert!(assemble(&[m1, m2], &[0, 0]).is_err());
    }

    #[test]
    fn base_candidates_keep_indices_and_no_override() {
        let metas = vec![CandidateMeta::new(7, "BASE", "base")];
        let out = base_candidates(&metas, "·base·", &|_| "".to_string());
        assert_eq!(out[0].meta.index, 7);
        assert!(!out[0].declared_override);
        assert_eq!(out[0].owner_package_id, "·base·");
    }
}
