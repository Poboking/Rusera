//! 宿主**表达式函数**注册表纯核（源 `core/fn/HostExpressionFunctions.kt`，167 行）。
//!
//! 与 CALLSHARP 语句通道（`NativeMethodRegistry`，`PluginMethods.kt:37-49`）互补：表达式函数
//! 出现在 `NAME(...)` 位置、**有返回类型**。原版只允许内建方法表 + 用户 `#FUNCTION`
//! （`IdentifierDictionary.cs:538-586`），没有宿主注册口——本通道是移植侧为第三方引擎扩展的
//! 能力，**无原版 C# 对应语义**，行为锚点取 Anchor/Eremuera 反编译树（lane-12 取证，TODO(verify)）。
//!
//! ## 本模块落地边界
//! 注册/校验/冲突/代数/撤销身份/用户函数对账全部是纯状态机，落在本 crate；下列深耦合面**不越界**：
//! - `BuiltinMethod` 描述符（`name`/`OperandType` 返回类型/arity/`evalRef`/`eval`）与
//!   `Builtins.registry` 静态内建表：Rust 侧内建注册面在 `rusera-vm-builtins`（生成表 + handler），
//!   无同名结构体；本模块以 [`HostExprEntry`] 泛型载荷 + 构造期注入的 `builtin_names` 集合承接
//!   「撞内建」判定，真正的 `Value` 求值闭包类型 `T` 由 exec/host 接线 lane 实例化。
//! - `RuntimeAux` 槽 `hostExpressionFunctions`（`HOST_EXPR_FN_SLOT`）与 `BuiltinEvalContext`
//!   派发优先级（用户 #FUNCTION > 内建 > 宿主 > Undefined）：属 `host/**`、`exec/**` 禁改面，
//!   写进「需接线」清单。
//!
//! 线程：VM 单线程（ADR-003），本表无锁；宿主须在装配段（任何表达式解析/执行之前）单线程完成
//! 注册（相位同 CALLSHARP wire → attach → prefill → drive，`PluginMethods.kt:226-232`）。

use std::collections::HashSet;

use crate::token_registry::{normalize_name, TokenRegistry};

/// 注册表挂的 aux 槽名（全小写前缀约定，同 `sharpMethods`/`sharpLink`，`HostExpressionFunctions.kt:147`）。
pub const HOST_EXPR_FN_SLOT: &str = "hostExpressionFunctions";

/// 一条宿主表达式函数描述符（Kotlin `BuiltinMethod` 的可离线投影）。
///
/// `body` 为 `None` 等价 Kotlin `eval == null`（注册期拒绝）；`has_eval_ref = true` 等价
/// `evalRef != null`（宿主函数不支持引用形参，注册期拒绝）。`T` 是未来的求值闭包类型
/// （exec/host 接线时填 `Fn(&[Option<Value>]) -> Value` 一类），本 crate 不反向依赖 expr/value。
#[derive(Clone, Debug)]
pub struct HostExprEntry<T> {
    pub name: String,
    pub min_args: usize,
    pub max_args: usize,
    /// 是否声明引用形参（Kotlin `BuiltinMethod.evalRef != null`）；宿主通道必须为 false。
    pub has_eval_ref: bool,
    /// 函数体；`None` = 缺函数体（注册期拒绝）。
    pub body: Option<T>,
}

impl<T> HostExprEntry<T> {
    pub fn new(name: impl Into<String>, min_args: usize, max_args: usize, body: T) -> Self {
        Self {
            name: name.into(),
            min_args,
            max_args,
            has_eval_ref: false,
            body: Some(body),
        }
    }

    /// 显式标记引用形参（仅用于构造拒绝用例；生产注册不应使用）。
    pub fn with_eval_ref(mut self) -> Self {
        self.has_eval_ref = true;
        self
    }

    /// 构造一个缺函数体的条目（仅用于注册校验测试/拒绝路径）。
    pub fn without_body(name: impl Into<String>, min_args: usize, max_args: usize) -> Self {
        Self {
            name: name.into(),
            min_args,
            max_args,
            has_eval_ref: false,
            body: None,
        }
    }
}

/// 注册成功后返回的句柄：`token` 供 [`HostExprRegistry::unregister`] 做引用相等撤销
/// （Kotlin `unregister(name, expected)` 的 `current === expected` 语义；Rust 无对象引用相等，
/// 用单调 token 等价「只在当前槽仍指向本次注册时移除」）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostExprRegistration {
    pub token: u64,
}

/// 注册拒绝原因（文案逐字照 `HostExpressionFunctions.kt:68-75`，未来接线映射 CodeEE/ErbError）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostExprRegisterError {
    pub message: String,
}

impl std::fmt::Display for HostExprRegisterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HostExprRegisterError {}

/// 宿主表达式函数注册表（每 VM 一份，挂 `RuntimeAux`；纯 core，无静态可变全局）。
#[derive(Debug)]
pub struct HostExprRegistry<T> {
    /// 大写名 → 条目；共享 [`TokenRegistry`] 给排序稳定名单、单调令牌与可见变更代数。
    table: TokenRegistry<HostExprEntry<T>>,
    /// 内建函数名集合（大写）；构造期注入，承接 `Builtins.registry[name] != null` 撞名判定。
    builtin_names: HashSet<String>,
}

impl<T> Default for HostExprRegistry<T> {
    fn default() -> Self {
        Self::new(HashSet::new())
    }
}

impl<T> HostExprRegistry<T> {
    /// `builtin_names` = 当前内建注册表的名字集合（大小写不敏感，内部统一大写）。
    pub fn new(builtin_names: impl IntoIterator<Item = String>) -> Self {
        Self {
            table: TokenRegistry::new(),
            builtin_names: builtin_names.into_iter().map(|n| normalize_name(&n)).collect(),
        }
    }

    /// 注册一个宿主表达式函数。校验顺序 = 名字非空 → 不可引用形参 → 函数体存在 →
    /// 撞内建 → 重复注册；任一不过关返回 [`HostExprRegisterError`]，**不落表**（失败不留半态）。
    pub fn register(&mut self, method: HostExprEntry<T>) -> Result<HostExprRegistration, HostExprRegisterError> {
        let key = normalize_name(&method.name);
        let rejection = self.rejection_of(&method, &key);
        if let Some(message) = rejection {
            return Err(HostExprRegisterError { message });
        }
        let token = self
            .table
            .insert_new(key, method)
            .expect("rejection_of checked key absence");
        Ok(HostExprRegistration { token })
    }

    /// 注册前校验；`None` = 通过，否则为拒绝原因文案（单点，失败不留半态）。
    fn rejection_of(&self, method: &HostExprEntry<T>, key: &str) -> Option<String> {
        let name = method.name.trim();
        if name.is_empty() {
            return Some("宿主表达式函数名不能为空".to_string());
        }
        if method.has_eval_ref {
            return Some(format!("宿主表达式函数 {name} 不支持引用形参（evalRef 必须为 null）"));
        }
        if method.body.is_none() {
            return Some(format!("宿主表达式函数 {name} 缺少函数体（eval 不能为 null）"));
        }
        if self.builtin_names.contains(key) {
            return Some(format!("宿主表达式函数 {name} 与内建函数重名"));
        }
        if self.table.contains(key) {
            return Some(format!("宿主表达式函数 {name} 重复注册"));
        }
        None
    }

    /// 撤销一次注册（重载 / 安装失败回滚 / shutdown）。
    ///
    /// 只在当前槽**仍指向** `registration.token` 时移除并返回 `true`；后续注册已覆盖/替换该名字
    /// 时不动它（防误删他人注册），返回 `false` 让调用方如实知道本次撤销没落上
    /// （同 `NativeMethodRegistry.unregister` 口径，`PluginMethods.kt:115-120`）。
    pub fn unregister(&mut self, name: &str, registration: HostExprRegistration) -> bool {
        self.table.remove_if_token(&normalize_name(name), registration.token)
    }

    /// 清空（RESTART / 重载插件 / 会话结束）；重复调用幂等（空表不递增代数）。
    pub fn clear(&mut self) {
        self.table.clear();
    }

    /// 查表；未注册返回 `None`（调用方决定报错口径 = 原「未定义的函数」）。
    pub fn find(&self, name: &str) -> Option<&HostExprEntry<T>> {
        self.table.get(&normalize_name(name))
    }

    /// 已注册名字（大小写不敏感排序，稳定输出；Kotlin `table.keys.toList()` 经 TreeMap 排序）。
    pub fn names(&self) -> Vec<String> {
        self.table.values().map(|e| e.name.clone()).collect()
    }

    /// 已注册描述符快照（profile / 兼容报告的 `native_functions` 消费面）。
    pub fn specs(&self) -> Vec<&HostExprEntry<T>> {
        self.table.values().collect()
    }

    /// 已注册条数。
    pub fn size(&self) -> usize {
        self.table.len()
    }

    /// 空表短路谓词（派发热路径的唯一判断）。
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// 注册面代数；变化即派发记忆需失效。
    pub fn generation(&self) -> u64 {
        self.table.generation()
    }

    /// 与脚本用户函数名表对账（装配段调用，相位同 CALLSHARP 装载趟裁决）。
    ///
    /// 用户 `#FUNCTION` 名在注册期还没装载，故冲突只能在装配段发现：命中即返回错误
    /// （Kotlin 抛 `CodeEE`），不静默让用户函数遮蔽宿主函数（也不让宿主遮蔽用户函数）。
    /// `reserved` 按名字大小写不敏感比较。
    pub fn validate_against(&self, reserved: &[String]) -> Result<(), HostExprRegisterError> {
        if self.table.is_empty() || reserved.is_empty() {
            return Ok(());
        }
        for key in self.table.keys() {
            if reserved.iter().any(|r| normalize_name(r) == *key) {
                let display = self
                    .table
                    .get(key)
                    .expect("key yielded by TokenRegistry::keys")
                    .name
                    .clone();
                return Err(HostExprRegisterError {
                    message: format!("宿主表达式函数 {display} 与脚本函数重名"),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builtins() -> HashSet<String> {
        ["PRINT", "GETKEY", "STR"].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn register_happy_and_duplicate_and_builtin_collision() {
        let mut reg: HostExprRegistry<fn(&[Option<i64>]) -> i64> = HostExprRegistry::new(builtins());
        let h = reg
            .register(HostExprEntry::new("MyFn", 1, 2, |_| 0))
            .unwrap();
        assert_eq!(reg.size(), 1);
        assert_eq!(reg.generation(), 1);
        assert!(reg.find("myfn").is_some()); // 大小写不敏感

        // 重复注册（大小写不同也算）。
        let dup = reg.register(HostExprEntry::new("MYFN", 1, 1, |_| 0));
        assert_eq!(dup.unwrap_err().message, "宿主表达式函数 MYFN 重复注册");

        // 撞内建。
        let collision = reg.register(HostExprEntry::new("print", 0, 0, |_| 0));
        assert_eq!(collision.unwrap_err().message, "宿主表达式函数 print 与内建函数重名");

        // 空白名。
        let blank = reg.register(HostExprEntry::new("  ", 0, 0, |_| 0));
        assert_eq!(blank.unwrap_err().message, "宿主表达式函数名不能为空");

        // 引用形参优先于缺函数体判定（校验顺序：evalRef 在 eval 之前）。
        let ref_first = reg.register(HostExprEntry::without_body("RefFn", 0, 0).with_eval_ref());
        assert_eq!(
            ref_first.unwrap_err().message,
            "宿主表达式函数 RefFn 不支持引用形参（evalRef 必须为 null）"
        );

        // 缺函数体。
        let no_body = reg.register(HostExprEntry::without_body("NoBody", 0, 0));
        assert_eq!(no_body.unwrap_err().message, "宿主表达式函数 NoBody 缺少函数体（eval 不能为 null）");

        // 失败不落表、不增代数。
        assert_eq!(reg.size(), 1);
        assert_eq!(reg.generation(), 1);
        assert_eq!(h.token, 1);
    }

    #[test]
    fn unregister_uses_token_identity_and_clear_idempotent() {
        let mut reg: HostExprRegistry<fn(&[Option<i64>]) -> i64> = HostExprRegistry::new(builtins());
        let h1 = reg.register(HostExprEntry::new("A", 0, 0, |_| 0)).unwrap();
        let h2 = reg.register(HostExprEntry::new("B", 0, 0, |_| 0)).unwrap();
        assert_eq!(reg.generation(), 2);

        // 错误 token 不撤销（后续注册已覆盖/替换该名字时防误删）。
        let stale = HostExprRegistration { token: 999 };
        assert!(!reg.unregister("A", stale));
        assert!(reg.find("A").is_some());
        assert_eq!(reg.generation(), 2);

        // 正确 token 撤销。
        assert!(reg.unregister("A", h1));
        assert!(reg.find("A").is_none());
        assert_eq!(reg.generation(), 3);
        // 重复撤销返回 false 且不增代数。
        assert!(!reg.unregister("A", h1));
        assert_eq!(reg.generation(), 3);

        // clear 幂等：空表不增代数。
        reg.clear();
        assert!(reg.is_empty());
        assert_eq!(reg.generation(), 4);
        reg.clear();
        assert_eq!(reg.generation(), 4);
        let _ = h2;
    }

    #[test]
    fn validate_against_user_functions_case_insensitive_and_sorted_names() {
        let mut reg: HostExprRegistry<fn(&[Option<i64>]) -> i64> = HostExprRegistry::new(HashSet::new());
        reg.register(HostExprEntry::new("Zeta", 0, 0, |_| 0)).unwrap();
        reg.register(HostExprEntry::new("alpha", 0, 0, |_| 0)).unwrap();
        assert_eq!(reg.names(), vec!["alpha".to_string(), "Zeta".to_string()]);

        // 无冲突通过。
        reg.validate_against(&["Other".to_string()]).unwrap();
        // 大小写不敏感命中。
        let err = reg.validate_against(&["ALPHA".to_string()]).unwrap_err();
        assert_eq!(err.message, "宿主表达式函数 alpha 与脚本函数重名");
    }

    #[test]
    fn names_are_trimmed_consistently_with_native_registry() {
        let mut reg: HostExprRegistry<fn(&[Option<i64>]) -> i64> =
            HostExprRegistry::new(HashSet::new());
        let token = reg
            .register(HostExprEntry::new("  Spaced  ", 0, 0, |_| 0))
            .unwrap();
        assert!(reg.find("spaced").is_some());
        assert!(reg.find(" spaced ").is_some());
        assert!(reg.unregister(" spaced ", token));
        assert!(reg.is_empty());
    }
}
