//! 目标引擎函数面可见性门控纯核（源 `core/fn/EngineSurface.kt`，109 行）。
//!
//! 原版 `EngineSurface` 是编译期内建查表的可注入视图（ENGC-3b，B6 接线）：erbcc 的
//! `--engine-profile` 通道把五个查表点（`ErbProgramCompiler` 两处、`ExprCallTable.classify`、
//! `ArgSignatureCheck` 两处）从直查 `Builtins.registry` 换成查 `CompileBuiltinView`。
//!
//! ## 本模块落地边界（编译期视图，仅落纯表判决）
//! - 已落地：可见名集合的**交集判决**（`declared ∪ PORT_EXTENSIONS` 与实际注册表取交集）、
//!   大小写不敏感、「不可见一律返回 `None`/`false`，绝不回落全量表」的门控形状。
//! - **属编译期/工具链退役面，不在 runtime crate 实现**（TODO(verify) 卡点）：
//!   - `CompileBuiltinView` trait 与 `FullRegistryView`（直通 `Builtins.registry`）：
//!     消费方是 `tools/erbcc`（Kotlin `ErbProgramCompiler`/`ExprCallTable`/`ArgSignatureCheck`
//!     的 Rust 移植在 `tools/erbcc-rs` 与 `rusera-vm-ir` 编译期面），需在 erbcc 编译 lane 接线；
//!   - `EngineProfileData.functionsOf(family)` 与 `PORT_EXTENSIONS` 名单唯一来自生成物
//!     `specs/engine-profiles.yaml`（`devtools/gen_engine_profiles.py`），本模块不装第二份名单；
//!   - `returnType`/`needsExprArgs`/`method`/`isPlaceholder` 依赖 `BuiltinMethod`/`OperandType`
//!     与活注册表，Rust 侧对应 `rusera-vm-tables` 生成表 + `rusera-vm-builtins` handler，接线时在
//!     编译期视图适配层组合，不在此重复定义。
//!
//! ## 为什么不可见必须返回 null（I4/D7）
//! 判决为不可见时，`lookup`/`return_type`/`method` 一律返回 `None`，让调用点落到既有
//! 「未定义的函数」报错路径（`Builtins.kt` dispatchFor → Undefined → `throw CodeEE("未定义的函数 $name")`；
//! 解析期 `ExprCallTable.classify`）。**禁止**写成「查全量表后按可见性过滤、滤不掉就回落全量表」
//! ——那会让被裁名重新漏出（门控失效）；`None` 是门控生效的唯一形状。

use std::collections::{HashMap, HashSet};

/// 目标引擎函数面门控（`EngineSurface.kt:89-125` 的纯集合部分）。
///
/// `declared` = 生成物 `functionsOf(family) ∪ PORT_EXTENSIONS` 的大写集合（构造期注入）；
/// 实际注册表在 [`EngineSurfaceGate::lookup`] / [`EngineSurfaceGate::visible_registered_names`]
/// 调用时注入，保持本 crate 不反向依赖 builtins/tables。
#[derive(Clone, Debug, Default)]
pub struct EngineSurfaceGate {
    declared: HashSet<String>,
}

impl EngineSurfaceGate {
    /// `declared` 为目标档声明函数名（原文或大写均可，内部统一大写；含端口扩展白名单）。
    pub fn new(declared: impl IntoIterator<Item = String>) -> Self {
        Self {
            declared: declared.into_iter().map(|n| n.trim().to_uppercase()).collect(),
        }
    }

    /// 名字在本档函数面是否可见（大小写不敏感，同 `Builtins` 注册表口径，`EngineSurface.kt:96-97`）。
    pub fn builtin_visible(&self, name: &str) -> bool {
        self.declared.contains(&name.trim().to_uppercase())
    }

    /// 本档可见且**已实现**的内建方法（`EngineSurface.kt:105-106`）。
    ///
    /// 不可见或未注册都返回 `None`；门控不能写成「查全量表后过滤不掉就回落」。
    /// `registered` 键为大写名（接线时由活注册表投影）。
    pub fn lookup<'a, T>(&self, name: &str, registered: &'a HashMap<String, T>) -> Option<&'a T> {
        if !self.builtin_visible(name) {
            return None;
        }
        registered.get(&name.trim().to_uppercase())
    }

    /// 已注册名字里本档可见的那些，保持注册表源序（`ENUMFUNC*` 的顺序口径，`EngineSurface.kt:112-113`）。
    pub fn visible_registered_names<'a>(&self, registered_names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        registered_names
            .into_iter()
            .filter(|n| self.builtin_visible(n))
            .map(|n| n.to_string())
            .collect()
    }

    /// 声明集合大小（诊断/测试用）。
    pub fn declared_count(&self) -> usize {
        self.declared.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersection_of_declared_and_registered() {
        // 声明含 A/B/C（C 是端口扩展），注册表只有 A/B/D。
        let gate = EngineSurfaceGate::new(["A", "B", "C"].map(str::to_string));
        let mut registered = HashMap::new();
        registered.insert("A".to_string(), 1u32);
        registered.insert("B".to_string(), 2u32);
        registered.insert("D".to_string(), 4u32);

        // A/B 可见且已实现；C 声明了但未实装 ⇒ 交集滤掉（lookup None）；D 实装但未声明 ⇒ 裁掉。
        assert!(gate.lookup("a", &registered).is_some());
        assert!(gate.lookup("B", &registered).is_some());
        assert!(gate.lookup("C", &registered).is_none());
        assert!(gate.lookup("D", &registered).is_none());
        assert_eq!(gate.visible_registered_names(["A", "B", "D"]), vec!["A", "B"]);
    }

    #[test]
    fn invisible_name_never_falls_back_to_full_table() {
        let gate = EngineSurfaceGate::new(["A"].map(str::to_string));
        let mut registered = HashMap::new();
        registered.insert("HIDDEN".to_string(), "body");
        // 即使注册表里有 HIDDEN，未声明 ⇒ None（门控唯一形状，不回落全量表）。
        assert!(gate.lookup("HIDDEN", &registered).is_none());
        assert!(!gate.builtin_visible("hidden"));
    }

    #[test]
    fn visible_names_preserve_registry_source_order() {
        let gate = EngineSurfaceGate::new(["ZETA", "ALPHA"].map(str::to_string));
        // 注册表源序 ZETA 在前、ALPHA 在后（非字母序），过滤后保持该序。
        let names = gate.visible_registered_names(["ZETA", "OTHER", "ALPHA"]);
        assert_eq!(names, vec!["ZETA", "ALPHA"]);
    }
}
