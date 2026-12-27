//! RESULT 写回端口（`ResultPort`）：存 `RESULT` 整数/字符串与 1-D RESULT 数组。
//!
//! 端口语义：
//! - `ResultPort::set_result_int`（既有 trait 方法）写整数标量 `RESULT`；
//! - 本 crate 同时在 `rusera-vm-ports/src/host_state.rs` 末尾为 `ResultPort` 追加了
//!   带默认实现的 `set_result_str` / `set_result_int1d` / `set_result_str1d`
//!   （不改既有签名；由组长合并该追加段）。C# 中 `RESULT` 系变量是 ERB 赋值目标，
//!   由 exec 在变量写回时调用这些方法；本宿主把值存进字段供 exec/测试读取。
//!
//! 存储约定：标量整数、标量字符串、1-D 整数数组、1-D 字符串数组各自独立保存
//! （对应 ERB 中 `RESULT`/`RESULTS` 及 `RESULT:i` 不同变量槽）；1-D 数组用 `BTreeMap`
//! 稀疏存储（索引可为任意整数，不因大下标预分配）。

use std::collections::BTreeMap;

use rusera_vm_ports::host_state::ResultPort;
use rusera_vm_types::ErbStr;

/// 可观测的 RESULT 写回宿主容器。
#[derive(Clone, Debug, PartialEq)]
pub struct HostResult {
    int_value: i64,
    str_value: ErbStr,
    int_1d: BTreeMap<i64, i64>,
    str_1d: BTreeMap<i64, ErbStr>,
}

impl Default for HostResult {
    fn default() -> Self {
        Self {
            int_value: 0,
            str_value: ErbStr::empty(),
            int_1d: BTreeMap::new(),
            str_1d: BTreeMap::new(),
        }
    }
}

impl HostResult {
    pub fn new() -> Self {
        Self::default()
    }

    /// 写整数标量 `RESULT`。
    pub fn set_int(&mut self, value: i64) {
        self.int_value = value;
    }

    /// 写字符串标量 `RESULTS`（`set_result_str`）。
    pub fn set_str(&mut self, value: &ErbStr) {
        self.str_value = value.clone();
    }

    /// 写字符串标量（&str 便捷形式）。
    pub fn set_str_text(&mut self, value: &str) {
        self.str_value = ErbStr::from_str(value);
    }

    /// 写 1-D 整数数组槽 `RESULT:index`。
    pub fn set_int1d(&mut self, index: i64, value: i64) {
        self.int_1d.insert(index, value);
    }

    /// 写 1-D 字符串数组槽 `RESULTS:index`。
    pub fn set_str1d(&mut self, index: i64, value: &ErbStr) {
        self.str_1d.insert(index, value.clone());
    }

    /// 写 1-D 字符串数组槽（&str 便捷形式）。
    pub fn set_str1d_text(&mut self, index: i64, value: &str) {
        self.str_1d.insert(index, ErbStr::from_str(value));
    }

    /// 当前整数标量 `RESULT`。
    pub fn int(&self) -> i64 {
        self.int_value
    }

    /// 当前字符串标量 `RESULTS`。
    pub fn str_value(&self) -> &ErbStr {
        &self.str_value
    }

    /// 读取 1-D 整数数组槽。
    pub fn int1d(&self, index: i64) -> Option<i64> {
        self.int_1d.get(&index).copied()
    }

    /// 读取 1-D 字符串数组槽。
    pub fn str1d(&self, index: i64) -> Option<&ErbStr> {
        self.str_1d.get(&index)
    }

    /// 1-D 整数数组已写入槽数。
    pub fn int1d_len(&self) -> usize {
        self.int_1d.len()
    }

    /// 1-D 字符串数组已写入槽数。
    pub fn str1d_len(&self) -> usize {
        self.str_1d.len()
    }

    /// 1-D 整数数组全部槽（按索引升序）。
    pub fn int1d_entries(&self) -> &BTreeMap<i64, i64> {
        &self.int_1d
    }

    /// 1-D 字符串数组全部槽（按索引升序）。
    pub fn str1d_entries(&self) -> &BTreeMap<i64, ErbStr> {
        &self.str_1d
    }
}

impl ResultPort for HostResult {
    fn set_result_int(&mut self, value: i64) {
        self.set_int(value);
    }

    fn set_result_str(&mut self, value: &ErbStr) -> Result<(), rusera_vm_types::ErbError> {
        self.set_str(value);
        Ok(())
    }

    fn set_result_int1d(&mut self, index: i64, value: i64) -> Result<(), rusera_vm_types::ErbError> {
        self.set_int1d(index, value);
        Ok(())
    }

    fn set_result_str1d(&mut self, index: i64, value: &ErbStr) -> Result<(), rusera_vm_types::ErbError> {
        self.set_str1d(index, value);
        Ok(())
    }

    fn results_str_len(&mut self) -> Result<usize, rusera_vm_types::ErbError> {
        Ok(self.str_1d.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_zero_and_empty() {
        let result = HostResult::new();
        assert_eq!(result.int(), 0);
        assert!(result.str_value().is_empty());
        assert_eq!(result.int1d_len(), 0);
        assert_eq!(result.str1d_len(), 0);
        assert_eq!(result.int1d(1), None);
        assert_eq!(result.str1d(1), None);
    }

    #[test]
    fn trait_writeback_stores_all_slot_kinds() {
        let mut result = HostResult::new();
        let port: &mut dyn ResultPort = &mut result;
        port.set_result_int(42);
        port.set_result_str(&ErbStr::from_str("hello")).unwrap();
        port.set_result_int1d(3, -7).unwrap();
        port.set_result_str1d(2, &ErbStr::from_str("slot2")).unwrap();
        port.set_result_int1d(1, 9).unwrap();
        port.set_result_str(&ErbStr::empty()).unwrap();

        assert_eq!(result.int(), 42);
        assert_eq!(result.int1d(3), Some(-7));
        assert_eq!(result.int1d(1), Some(9));
        assert_eq!(result.int1d(2), None);
        assert_eq!(result.int1d_len(), 2);
        assert_eq!(
            result.str1d(2).map(|s| s.to_string()),
            Some("slot2".to_string())
        );
        assert_eq!(result.str1d_len(), 1);
        assert_eq!(
            result.int1d_entries().keys().copied().collect::<Vec<_>>(),
            vec![1, 3]
        );
    }

    #[test]
    fn later_writes_overwrite_same_slot_without_touching_others() {
        let mut result = HostResult::new();
        result.set_str_text("first");
        result.set_str(&ErbStr::from_str("second"));
        result.set_int1d(0, 1);
        result.set_int1d(0, 2);
        result.set_str1d_text(0, "a");
        result.set_str1d(0, &ErbStr::from_str("b"));
        assert_eq!(result.str_value().to_string(), "second");
        assert_eq!(result.int1d(0), Some(2));
        assert_eq!(
            result.str1d(0).map(|s| s.to_string()),
            Some("b".to_string())
        );
        assert_eq!(result.int(), 0);
    }

    #[test]
    fn large_sparse_indexes_do_not_allocate_dense_storage() {
        let mut result = HostResult::new();
        result.set_int1d(1_000_000, 5);
        result.set_str1d_text(-3, "neg");
        assert_eq!(result.int1d_len(), 1);
        assert_eq!(result.int1d(1_000_000), Some(5));
        assert_eq!(result.str1d_len(), 1);
        assert_eq!(
            result.str1d(-3).map(|s| s.to_string()),
            Some("neg".to_string())
        );
    }
}
