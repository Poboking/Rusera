//! 名字索引 + 单调令牌的共享注册表内核（CALLSHARP / 宿主表达式函数共用）。

use std::collections::BTreeMap;

/// 注册名统一口径：去首尾空白后按 Unicode 大写折叠。
pub(crate) fn normalize_name(name: &str) -> String {
    name.trim().to_uppercase()
}

#[derive(Clone, Debug)]
struct Entry<T> {
    value: T,
    token: u64,
}

/// 有序名字表 + 身份令牌 + 可见变更代数。策略（撞名/内建/覆盖留痕）由上层负责。
#[derive(Clone, Debug)]
pub(crate) struct TokenRegistry<T> {
    entries: BTreeMap<String, Entry<T>>,
    next_token: u64,
    generation: u64,
}

impl<T> TokenRegistry<T> {
    pub(crate) fn new() -> Self {
        Self { entries: BTreeMap::new(), next_token: 1, generation: 0 }
    }

    fn mint_token(&mut self) -> u64 {
        let token = self.next_token;
        self.next_token = self
            .next_token
            .checked_add(1)
            .expect("registration token space exhausted");
        token
    }

    pub(crate) fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    pub(crate) fn get(&self, key: &str) -> Option<&T> {
        self.entries.get(key).map(|entry| &entry.value)
    }

    pub(crate) fn token_of(&self, key: &str) -> Option<u64> {
        self.entries.get(key).map(|entry| entry.token)
    }

    /// 仅当键不存在时插入；成功返回新令牌并递增代数。
    pub(crate) fn insert_new(&mut self, key: String, value: T) -> Option<u64> {
        if self.entries.contains_key(&key) {
            return None;
        }
        let token = self.mint_token();
        self.entries.insert(key, Entry { value, token });
        self.generation += 1;
        Some(token)
    }

    /// 仅当键已存在时替换；返回 `(新令牌, 被替换值, 旧令牌)` 并递增代数。
    pub(crate) fn replace_existing(&mut self, key: String, value: T) -> Option<(u64, T, u64)> {
        if !self.entries.contains_key(&key) {
            return None;
        }
        let token = self.mint_token();
        let previous = self.entries.insert(key, Entry { value, token })?;
        self.generation += 1;
        Some((token, previous.value, previous.token))
    }

    /// 当前槽仍持 `expected` 令牌时移除；成功才递增代数。
    pub(crate) fn remove_if_token(&mut self, key: &str, expected: u64) -> bool {
        if self.token_of(key) != Some(expected) {
            return false;
        }
        let removed = self.entries.remove(key).is_some();
        if removed {
            self.generation += 1;
        }
        removed
    }

    /// 当前槽仍持 `expected_current` 时把旧值与旧令牌放回；成功才递增代数。
    pub(crate) fn restore_if_token(
        &mut self,
        key: String,
        expected_current: u64,
        value: T,
        previous_token: u64,
    ) -> bool {
        if self.token_of(&key) != Some(expected_current) {
            return false;
        }
        self.entries.insert(key, Entry { value, token: previous_token });
        self.generation += 1;
        true
    }

    /// 空表幂等清空；只有实际移除条目才递增代数。
    pub(crate) fn clear(&mut self) {
        if self.entries.is_empty() {
            return;
        }
        self.entries.clear();
        self.generation += 1;
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &String> {
        self.entries.keys()
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &T> {
        self.entries.values().map(|entry| &entry.value)
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}

impl<T> Default for TokenRegistry<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_trims_and_uppercases() {
        assert_eq!(normalize_name("  ModelSet  "), "MODELSET");
        assert_eq!(normalize_name(" "), "");
    }

    #[test]
    fn token_identity_and_generation_are_exact() {
        let mut table = TokenRegistry::new();
        let t1 = table.insert_new(normalize_name("A"), "one").unwrap();
        assert!(table.insert_new(normalize_name(" a "), "dup").is_none());
        let (t2, old, old_token) = table.replace_existing(normalize_name("a"), "two").unwrap();
        assert_eq!(old, "one");
        assert_eq!(old_token, t1);
        assert!(!table.remove_if_token("A", t1));
        assert_eq!(table.generation(), 2);
        assert!(table.restore_if_token("A".to_string(), t2, old, t1));
        assert_eq!(table.get("A"), Some(&"one"));
        assert_eq!(table.token_of("A"), Some(t1));
        assert_eq!(table.generation(), 3);
        table.clear();
        table.clear();
        assert_eq!(table.generation(), 4);
    }
}
