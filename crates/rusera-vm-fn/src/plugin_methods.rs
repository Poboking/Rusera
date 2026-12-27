//! `PluginMethods.kt` 中**可离线纯逻辑化**的部分（W28-L5 轮3）：CALLSHARP 本地方法的
//! 出参槽 [`NativeParam`] 与名字→方法注册表 [`NativeMethodRegistry`] 纯核。
//!
//! 语义锚（Kotlin `core/fn/PluginMethods.kt`）：
//! - [`NativeParam`]：`:37-52`，`CALLSHARP` 无返回值、出参全靠改数组元素；`copy()` 供异步派发快照。
//! - [`NativeMethodRegistry`]：`:120-216`，注册/显式替换/按身份撤销/覆盖回滚/覆盖留痕/排序名单。
//!
//! ## 与 Kotlin 的一处适配（身份语义）
//! Kotlin `unregister(name, expected)` / `restore(..., expectedCurrent, ...)` 用**引用相等**
//! （`methods[key] !== expected`）判定「当前槽仍指向调用方所持实例」。Rust 侧方法体通常是
//! `Arc<dyn Fn>`/闭包，本纯核不假设 `T` 可比较，故每次 `register`/`replace` 发一个单调
//! **注册令牌** `u64`（与同 crate [`crate::host_expr_fn::HostExprRegistry`] 的 token 身份同形）；
//! `unregister`/`restore` 改按令牌匹配。宿主装配层（`rusera-vm-host`/exec 接线，本 lane 禁改）
//! 负责把方法句柄映射到令牌。令牌只在本注册表内有效，不跨实例。
//!
//! ## 未在本模块落地（需接线，见交付报告）
//! - `NativeMethod` 函数式接口 / `BlockingNativeMethod` 装饰器（`:58-98`）：运行时 trait 对象与
//!   阻塞标记，属 host/exec 装配；本核用泛型 `T` 承载任意方法体。
//! - `nativeMethods(aux)`（`:222-223`）挂 `RuntimeAux` 槽 `sharpMethods`：`store.aux` 属禁改面。
//! - `SharpLinkTable`（`:282-295`）/`sharpLinks(aux)`/`prefillSharpLinks`（`:301-347`）：
//!   行级联结裁决，键为语句池下标或 `SpCallSharpArgument` 实例身份，预填扫 `program` 的
//!   CALL_SHARP 记录标签，属 exec/ir 接线；其表体只是 `HashMap<Any, Link>`，无独立领域语义，
//!   不在 fn crate 复制。
//! - `registerPluginMethods` 注册闭包依赖 `BuiltinRegistry`/`BuiltinContext`/`Value` 与 exec 派发。

use std::collections::HashSet;

use crate::token_registry::{normalize_name, TokenRegistry};

/// CALLSHARP 单个实参/出参槽（`PluginMethods.kt:37-52`）。
///
/// `is_string` 标记转换期来源类型；`int_value`/`str_value` 是两个方向的承载值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeParam {
    pub is_string: bool,
    pub int_value: i64,
    pub str_value: String,
}

impl NativeParam {
    pub fn new_int(int_value: i64) -> Self {
        Self { is_string: false, int_value, str_value: String::new() }
    }

    pub fn new_str(str_value: impl Into<String>) -> Self {
        Self { is_string: true, int_value: 0, str_value: str_value.into() }
    }

}

/// 注册表操作错误（Kotlin 侧分别抛 `CodeEE`/`IllegalArgumentException`；接线层映射到对应错误类型）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeRegistryError {
    pub message: String,
}

impl std::fmt::Display for NativeRegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for NativeRegistryError {}

/// 名字（大写化键）→ 本地方法的注册表纯核（`PluginMethods.kt:120-216`）。
///
/// 键恒按大写化取（= 原版 `Config.IgnoreCase=true` 一侧；`IgnoreCase=false` 的原文键口径
/// 差异登记 TODO(verify)，见类 KDoc `:100-108`）。
#[derive(Clone, Debug)]
pub struct NativeMethodRegistry<T> {
    methods: TokenRegistry<T>,
    /// 被 `replace`/`replace_returning_previous` 覆盖过的名字（大写键；会话内累计，`clear` 归零）。
    overridden: HashSet<String>,
}

impl<T> Default for NativeMethodRegistry<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> NativeMethodRegistry<T> {
    pub fn new() -> Self {
        Self { methods: TokenRegistry::new(), overridden: HashSet::new() }
    }

    /// 新增注册（`PluginMethods.kt:127-131`）：重名报错，复刻原版 `Dictionary.Add` 崩溃口径。
    /// 成功返回新注册令牌。
    pub fn register(&mut self, name: &str, method: T) -> Result<u64, NativeRegistryError> {
        let key = normalize_name(name);
        if self.methods.contains(&key) {
            return Err(NativeRegistryError { message: format!("本地方法 {name} 重复注册") });
        }
        let token = self
            .methods
            .insert_new(key, method)
            .expect("contains check above proved key absent");
        Ok(token)
    }

    /// 显式替换已存在注册（`PluginMethods.kt:139-146`）：未注册 fail-closed 报错；覆盖留痕。
    /// 成功返回新令牌；旧方法被丢弃（需要回滚用 [`Self::replace_returning_previous`]）。
    pub fn replace(&mut self, name: &str, method: T) -> Result<u64, NativeRegistryError> {
        let key = normalize_name(name);
        if !self.methods.contains(&key) {
            return Err(NativeRegistryError {
                message: format!("本地方法 {name} 未注册，replace 只能替换已存在的注册（新增用 register）"),
            });
        }
        let (token, _, _) = self
            .methods
            .replace_existing(key.clone(), method)
            .expect("contains check above proved key present");
        self.overridden.insert(key);
        Ok(token)
    }

    /// 同 [`Self::replace`] 闸，但返回被换掉的旧方法与其令牌，供覆盖方撤销回滚（`:164-172`）。
    pub fn replace_returning_previous(
        &mut self,
        name: &str,
        method: T,
    ) -> Result<(u64, T, u64), NativeRegistryError> {
        let key = normalize_name(name);
        let (token, previous, previous_token) = self
            .methods
            .replace_existing(key.clone(), method)
            .ok_or_else(|| NativeRegistryError {
                message: format!(
                    "本地方法 {name} 未注册，replace 只能替换已存在的注册（新增用 register）"
                ),
            })?;
        self.overridden.insert(key);
        Ok((token, previous, previous_token))
    }

    /// 撤销一次注册（`:153-158`）：仅当当前槽令牌仍等于 `expected_token` 时移除并返回 true；
    /// 后续 mod 已覆盖该名字（令牌不同）时不动它，返回 false。
    pub fn unregister(&mut self, name: &str, expected_token: u64) -> bool {
        self.methods.remove_if_token(&normalize_name(name), expected_token)
    }

    /// 回滚一次覆盖（`:180-191`）：当前槽令牌仍是 `expected_current_token` 时把 `previous`
    /// （持 `previous_token`）放回并返回 true；否则不动返回 false。
    /// `was_previously_overridden=false`（覆盖前是宿主内建）时清掉该名字的覆盖留痕；
    /// true（先注册者本身也是覆盖）时保留留痕。
    pub fn restore(
        &mut self,
        name: &str,
        expected_current_token: u64,
        previous: T,
        previous_token: u64,
        was_previously_overridden: bool,
    ) -> bool {
        let key = normalize_name(name);
        if !self.methods.restore_if_token(
            key.clone(),
            expected_current_token,
            previous,
            previous_token,
        ) {
            return false;
        }
        if !was_previously_overridden {
            self.overridden.remove(&key);
        }
        true
    }

    /// 该名字是否被 replace 覆盖过（`:194`）。
    pub fn is_overridden(&self, name: &str) -> bool {
        self.overridden.contains(&normalize_name(name))
    }

    /// 被覆盖过的名字（大写键，排序；`:197`）。
    pub fn overridden_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.overridden.iter().cloned().collect();
        names.sort_unstable();
        names
    }

    /// 查表（`:200`）；未注册返回 None。
    pub fn find(&self, name: &str) -> Option<&T> {
        self.methods.get(&normalize_name(name))
    }

    /// 查表并返回当前令牌（接线层做身份撤销用）。
    pub fn find_token(&self, name: &str) -> Option<u64> {
        self.methods.token_of(&normalize_name(name))
    }

    /// 是否存在（`:203`）。
    pub fn has(&self, name: &str) -> bool {
        self.methods.contains(&normalize_name(name))
    }

    /// 已注册名单（大写键，排序；`:206`）。
    pub fn names(&self) -> Vec<String> {
        self.methods.keys().cloned().collect()
    }

    /// 清空（`:212-215`）：覆盖留痕随表归零。
    pub fn clear(&mut self) {
        self.methods.clear();
        self.overridden.clear();
    }

    pub fn len(&self) -> usize {
        self.methods.len()
    }

    pub fn is_empty(&self) -> bool {
        self.methods.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_duplicate_and_find_names() {
        let mut reg: NativeMethodRegistry<&'static str> = NativeMethodRegistry::new();
        let t1 = reg.register("ModelSet", "model").unwrap();
        assert!(t1 > 0);
        assert!(reg.register("modelSet", "dup").is_err()); // 大小写不敏感撞名
        assert_eq!(reg.find("MODELSET"), Some(&"model"));
        assert!(reg.has("modelset"));
        assert_eq!(reg.names(), vec!["MODELSET".to_string()]);
        assert_eq!(reg.len(), 1);
    }

    #[test]
    fn replace_overrides_and_token_unregister_guard() {
        let mut reg: NativeMethodRegistry<&'static str> = NativeMethodRegistry::new();
        let t1 = reg.register("Chat", "v1").unwrap();
        assert!(!reg.is_overridden("chat"));
        // 未注册名字 replace 必须 fail-closed。
        assert!(reg.replace("Nope", "x").is_err());
        let (t2, old, old_token) = reg.replace_returning_previous("chat", "v2").unwrap();
        assert_eq!(old, "v1");
        assert_eq!(old_token, t1);
        assert!(t2 != t1);
        assert!(reg.is_overridden("CHAT"));
        assert_eq!(reg.find("Chat"), Some(&"v2"));
        // 错误令牌撤销不动当前槽。
        assert!(!reg.unregister("chat", t1));
        assert_eq!(reg.find("chat"), Some(&"v2"));
        assert!(reg.unregister("chat", t2));
        assert!(!reg.has("chat"));
        // Kotlin `unregister`（:153-158）只删 methods 槽，不清 overriddenKeys 留痕。
        assert!(reg.is_overridden("chat"));
    }

    #[test]
    fn restore_chain_and_clear_resets_marks() {
        let mut reg: NativeMethodRegistry<&'static str> = NativeMethodRegistry::new();
        let t1 = reg.register("Chat", "host").unwrap();
        let (t2, _old, _old_tok) = reg.replace_returning_previous("chat", "mod").unwrap();
        assert!(reg.is_overridden("chat"));
        // 当前槽已被 t2 占据；用旧令牌 restore 失败。
        assert!(!reg.restore("chat", t1, "host", t1, false));
        // 用当前令牌回滚到宿主内建（was_previously_overridden=false）→ 清覆盖留痕。
        assert!(reg.restore("chat", t2, "host", t1, false));
        assert_eq!(reg.find("chat"), Some(&"host"));
        assert!(!reg.is_overridden("chat"));
        // 链式覆盖：先注册者本身是覆盖时保留留痕。
        let t3 = reg.replace("chat", "mod2").unwrap();
        assert!(reg.restore("chat", t3, "mod", t2, true));
        assert!(reg.is_overridden("chat"));
        reg.clear();
        assert!(reg.is_empty());
        assert!(reg.overridden_names().is_empty());
    }

    #[test]
    fn overridden_names_are_sorted() {
        let mut reg: NativeMethodRegistry<&'static str> = NativeMethodRegistry::new();
        for name in ["zeta", "alpha", "Mu", "beta"] {
            reg.register(name, "v1").unwrap();
            reg.replace(name, "v2").unwrap();
        }
        assert_eq!(
            reg.overridden_names(),
            vec!["ALPHA".to_string(), "BETA".to_string(), "MU".to_string(), "ZETA".to_string()]
        );
    }

    #[test]
    fn native_param_clone_carries_both_kinds() {
        let i = NativeParam::new_int(42);
        assert!(!i.is_string);
        assert_eq!(i.int_value, 42);
        let s = NativeParam::new_str("hi");
        assert!(s.is_string);
        assert_eq!(s.str_value, "hi");
        let mut snap = s.clone();
        snap.str_value.push('!');
        assert_eq!(s.str_value, "hi"); // 快照独立
    }

    #[test]
    fn names_are_trimmed_consistently_and_previous_token_is_preserved() {
        let mut reg: NativeMethodRegistry<&'static str> = NativeMethodRegistry::new();
        let t1 = reg.register("  Chat  ", "v1").unwrap();
        assert_eq!(reg.find("CHAT"), Some(&"v1"));
        assert_eq!(reg.find_token(" chat "), Some(t1));
        assert!(reg.register("CHAT", "dup").is_err());
        let (t2, previous, previous_token) =
            reg.replace_returning_previous(" chat ", "v2").unwrap();
        assert_eq!(previous, "v1");
        assert_eq!(previous_token, t1);
        assert_ne!(t2, t1);
        assert!(reg.restore("CHAT ", t2, previous, previous_token, false));
        assert_eq!(reg.find("  chat"), Some(&"v1"));
        assert_eq!(reg.find_token("Chat"), Some(t1));
        assert!(!reg.is_overridden("cHaT"));
    }
}
