//! 会话级 aux 槽容器（Kotlin `RuntimeAux` / `VariableStore.aux` 的 Rust 最小真实移植）。
//!
//! 原版 `VariableStore.aux` 是一个按字符串键存放任意会话级对象的槽表（`save.wiring`、
//! `save.sidecar`、`mod.events.handlers` 等家族前缀键），语句层与函数层经同一个 `VariableStore`
//! 都能现读。Rust 侧此前没有对应容器，本模块提供**真实**的类型化槽表（非空 trait 壳）：
//! - [`AuxSlotMap::slot_or_init`] 对应 Kotlin `aux.slot(key) { init }`：已存在则原样返回（重复安装保留先装），
//!   不存在则用工厂建一个；
//! - [`AuxSlotMap::peek`]/[`AuxSlotMap::get`] 对应 `aux.peek(key)`：未装配返回 `None`，不抛错；
//! - [`AuxSlotMap::insert`]/[`AuxSlotMap::remove`] 供装配/卸载。
//!
//! 纯 core 语义、单线程使用，值 bound 取 `Any + Send`（不要求 `Sync`，以容纳 `Box<dyn FnOnce()>`
//! 这类非 Sync 待办）。不持静态可变全局；每个 `VariableStore` 拥有自己的 `aux`。
//!
//! 锚点：`SaveWiring.kt:67`（AUX_SLOT）、`SidecarSaveWiring.kt:122`、`ModEventWiring.kt:48`。

use std::any::Any;
use std::collections::{hash_map::Entry, HashMap};

/// 同键槽已装配不同类型时返回的显式错误；不再因 `downcast` 失败而 panic。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuxSlotError {
    pub key: String,
    pub expected: &'static str,
    pub found: &'static str,
}

impl std::fmt::Display for AuxSlotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "aux 槽 `{}` 类型冲突：期望 {}，已有 {}",
            self.key, self.expected, self.found
        )
    }
}

impl std::error::Error for AuxSlotError {}

/// 字符串键 → 任意 `Send` 值的会话级槽表。
struct SlotValue {
    value: Box<dyn Any + Send>,
    /// 与值同时记录具体 Rust 类型名；`dyn Any` 本身只暴露 `type_id`，这里保留可读诊断。
    type_name: &'static str,
}

impl SlotValue {
    fn new<T: Any + Send>(value: T) -> Self {
        Self { value: Box::new(value), type_name: std::any::type_name::<T>() }
    }
}

#[derive(Default)]
pub struct AuxSlotMap {
    slots: HashMap<String, SlotValue>,
}

impl AuxSlotMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// 读槽（类型不符/不存在均返回 `None`，对应 `peek`）。
    pub fn get<T: Any + Send>(&self, key: &str) -> Option<&T> {
        self.slots.get(key).and_then(|slot| slot.value.downcast_ref::<T>())
    }

    /// [`AuxSlotMap::get`] 的别名（贴近 Kotlin `peek` 命名）。
    pub fn peek<T: Any + Send>(&self, key: &str) -> Option<&T> {
        self.get(key)
    }

    /// 可变读槽。
    pub fn get_mut<T: Any + Send>(&mut self, key: &str) -> Option<&mut T> {
        self.slots
            .get_mut(key)
            .and_then(|slot| slot.value.downcast_mut::<T>())
    }

    /// 取已存在槽；不存在则用 `init` 建一个并返回可变引用（对应 `aux.slot(key) { init }`）。
    /// 重复调用同一键时 `init` 不会被执行（保留先装的那份，对齐 Kotlin 装配语义）。
    pub fn slot_or_init<T: Any + Send>(
        &mut self,
        key: &str,
        init: impl FnOnce() -> T,
    ) -> Result<&mut T, AuxSlotError> {
        let expected = std::any::type_name::<T>();
        let entry = self.slots.entry(key.to_string());
        let inserted = match entry {
            Entry::Occupied(occupied) => occupied.into_mut(),
            Entry::Vacant(vacant) => vacant.insert(SlotValue::new(init())),
        };
        let found = inserted.type_name;
        match inserted.value.downcast_mut::<T>() {
            Some(value) => Ok(value),
            None => Err(AuxSlotError { key: key.to_string(), expected, found }),
        }
    }

    /// 直接放入一个值，返回被替换的旧值（若有）。
    pub fn insert<T: Any + Send>(&mut self, key: impl Into<String>, value: T) -> Option<Box<dyn Any + Send>> {
        self.slots.insert(key.into(), SlotValue::new(value)).map(|slot| slot.value)
    }

    /// 移除并返回槽值。
    pub fn remove(&mut self, key: &str) -> Option<Box<dyn Any + Send>> {
        self.slots.remove(key).map(|slot| slot.value)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.slots.contains_key(key)
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn clear(&mut self) {
        self.slots.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_or_init_keeps_first_install_and_peek_typed() {
        let mut aux = AuxSlotMap::new();
        let first = aux.slot_or_init("save.wiring", || 20_i32).unwrap();
        assert_eq!(*first, 20);
        // 重复安装：工厂不执行，保留先装值。
        let again = aux.slot_or_init("save.wiring", || 80_i32).unwrap();
        assert_eq!(*again, 20);
        assert_eq!(aux.peek::<i32>("save.wiring"), Some(&20));
        assert_eq!(aux.peek::<String>("save.wiring"), None);
        assert!(!aux.contains_key("missing"));
    }

    #[test]
    fn slot_or_init_reports_type_conflict_without_panicking() {
        let mut aux = AuxSlotMap::new();
        aux.slot_or_init("same", || 7_i32).unwrap();
        let error = aux.slot_or_init("same", || String::from("x")).unwrap_err();
        assert_eq!(error.key, "same");
        assert!(error.expected.contains("String"));
        assert!(error.found.contains("i32"));
        assert_eq!(aux.get::<i32>("same"), Some(&7));
    }

    #[test]
    fn insert_remove_and_clear() {
        let mut aux = AuxSlotMap::new();
        aux.insert("k", "v".to_string());
        assert_eq!(aux.get::<String>("k").map(String::as_str), Some("v"));
        assert!(aux.remove("k").is_some());
        assert!(aux.is_empty());
        aux.insert("a", 1u32);
        aux.insert("b", 2u32);
        aux.clear();
        assert!(aux.is_empty());
    }
}
