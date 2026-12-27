//! `core/host/RuntimeAux.kt:19-97` 等价：每 VM 一份的弱类型名值槽容器。
//!
//! Kotlin 用 `HashMap<String, Any>` + `reified` 当场类型校验；Rust 用
//! `HashMap<String, Box<dyn Any>>` + `downcast_ref/mut`。槽一旦创建即固定类型，
//! 取错类型属于编程错误（对应 Kotlin `ClassCastException`），这里返回 [`AuxTypeError`]
//! 由调用方决定 panic 还是上抛，不静默返回错误类型。
//!
//! 关闭语义映射：Kotlin `clear()` 逐个调 `AutoCloseable.close()`（SQLite 连接等）；
//! Rust 侧 `clear()` 直接 drop 槽值，值的 `Drop` 实现即等价 close（连接/文件句柄收口）。
//! 本容器非线程安全（VM 单线程，ADR-003），与 Kotlin 一致。

use std::any::Any;
use std::collections::BTreeMap;

/// 槽类型不符（对应 Kotlin `ClassCastException`，带槽名与期望类型）。
#[derive(Debug, Clone)]
pub struct AuxTypeError {
    pub slot: String,
    pub expected: &'static str,
    /// 槽内实际值的具体类型名（创建槽时由 `type_name::<T>()` 记录）。
    pub actual: &'static str,
}

impl std::fmt::Display for AuxTypeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "槽 '{}' 已存放其它类型：实际 {}，本处要求 {}",
            self.slot, self.actual, self.expected
        )
    }
}

impl std::error::Error for AuxTypeError {}

/// 弱类型名值槽（`RuntimeAux.kt:19`）。
#[derive(Default)]
pub struct RuntimeAux {
    slots: BTreeMap<String, AuxEntry>,
}

/// 槽条目：值 + 创建时记录的具体类型名（供类型不符错误报告实际类型）。
struct AuxEntry {
    value: Box<dyn Any>,
    type_name: &'static str,
}

impl AuxEntry {
    fn new<T: Any>(value: T) -> Self {
        Self { value: Box::new(value), type_name: std::any::type_name::<T>() }
    }
}

impl RuntimeAux {
    pub fn new() -> Self {
        Self::default()
    }

    /// 取槽；不存在则用 `create` 建一个并存入（`RuntimeAux.kt:35-47`）。
    /// 同名槽已存在但类型不符时返回 [`AuxTypeError`]，不覆盖。
    pub fn slot<T: Any>(
        &mut self,
        name: &str,
        create: impl FnOnce() -> T,
    ) -> Result<&mut T, AuxTypeError> {
        let expected = std::any::type_name::<T>();
        // 一次 entry 查表：空槽创建并记录具体类型，占用槽沿用原值做 downcast 校验。
        let entry = self.slots.entry(name.to_string()).or_insert_with(|| AuxEntry::new(create()));
        let actual = entry.type_name;
        entry.value.downcast_mut::<T>().ok_or_else(|| AuxTypeError {
                slot: name.to_string(),
                expected,
                actual,
            })
    }

    /// 只查不建；不存在返回 `Ok(None)`；类型不符返回 `Err`（`RuntimeAux.kt:50-58`）。
    pub fn peek<T: Any>(&self, name: &str) -> Result<Option<&T>, AuxTypeError> {
        match self.slots.get(name) {
            None => Ok(None),
            Some(b) => b.value.downcast_ref::<T>().map(Some).ok_or_else(|| AuxTypeError {
                slot: name.to_string(),
                expected: std::any::type_name::<T>(),
                actual: b.type_name,
            }),
        }
    }

    /// 可变只查不建（类型不符同 [`RuntimeAux::peek`]）。
    pub fn peek_mut<T: Any>(&mut self, name: &str) -> Result<Option<&mut T>, AuxTypeError> {
        match self.slots.get_mut(name) {
            None => Ok(None),
            Some(b) => b.value.downcast_mut::<T>().map(Some).ok_or_else(|| AuxTypeError {
                slot: name.to_string(),
                expected: std::any::type_name::<T>(),
                actual: b.type_name,
            }),
        }
    }

    /// 摘除并返回槽值（GameAsyncWiring 换实现时先摘旧槽；`GameAsyncWiring.kt:65`）。
    pub fn remove(&mut self, name: &str) -> Option<Box<dyn Any>> {
        self.slots.remove(name).map(|entry| entry.value)
    }

    /// 清空全部槽（RESTART/读档重建；drop 即关闭原生资源，`RuntimeAux.kt:76-94`）。
    pub fn clear(&mut self) {
        self.slots.clear();
    }

    /// 槽名集合（`RuntimeAux.kt:96`）。
    pub fn slot_names(&self) -> impl Iterator<Item = &str> {
        self.slots.keys().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

#[cfg(test)]
mod host_p4_aux_actual_type_tests {
    use super::*;

    #[test]
    fn type_mismatch_reports_actual_and_expected_types() {
        let mut aux = RuntimeAux::new();
        let _ = aux.slot("flag", || 7u32).unwrap();
        let err = aux.peek::<String>("flag").unwrap_err();
        assert!(err.actual.contains("u32"), "actual={}", err.actual);
        assert!(err.expected.contains("String"), "expected={}", err.expected);
        let msg = err.to_string();
        assert!(msg.contains("实际") && msg.contains("u32") && msg.contains("String"), "{msg}");
        assert!(aux.peek_mut::<bool>("flag").is_err());
    }
}
