//! 配置覆盖表的确定性键查找（兼容旧 `trim().to_uppercase()` 口径但不受 HashMap 迭代序影响）。

use std::collections::HashMap;

/// 与 `raw.trim().to_uppercase()` 对固定大写候选键做等价比较；常见 ASCII/日文键不分配。
fn matches_normalized(raw: &str, candidate_upper: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.eq_ignore_ascii_case(candidate_upper)
        || (!trimmed.is_ascii() && trimmed.to_uppercase() == candidate_upper)
}

/// 按 `keys` 的固定候选顺序查找：先各候选精确键，再各候选的大小写不敏感键。
/// 同一候选存在多个仅大小写/空白不同的原始键时取字典序最小者，保证跨进程稳定。
pub(crate) fn lookup<'a>(
    entries: &'a HashMap<String, String>,
    keys: &[&str],
) -> Option<&'a str> {
    for key in keys {
        if let Some(value) = entries.get(*key) {
            return Some(value.as_str());
        }
    }
    for key in keys {
        let mut best: Option<&String> = None;
        for raw_key in entries.keys() {
            if matches_normalized(raw_key, key)
                && best.map_or(true, |current| raw_key.as_str() < current.as_str())
            {
                best = Some(raw_key);
            }
        }
        if let Some(raw_key) = best {
            return entries.get(raw_key).map(String::as_str);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYS: &[&str] = &["FIRST KEY", "第一キー", "THIRD KEY"];

    fn entries(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn synonyms_follow_fixed_candidate_order_not_hash_order() {
        for reverse in [false, true] {
            let mut pairs = vec![(" third key ", "3"), ("第一キー", "2")];
            if reverse {
                pairs.reverse();
            }
            assert_eq!(lookup(&entries(&pairs), KEYS), Some("2"));
        }
    }

    #[test]
    fn exact_key_wins_and_case_variants_pick_lexicographic_minimum() {
        let exact = entries(&[("FIRST KEY", "1"), (" first key ", "lower")]);
        assert_eq!(lookup(&exact, KEYS), Some("1"));
        // 无精确键：同一候选取原始键字典序最小者（空格 < 'F'，大小写稳定）。
        let variants = entries(&[("first key", "lower"), ("FIRST KEY ", "upper")]);
        assert_eq!(lookup(&variants, KEYS), Some("upper"));
        assert_eq!(lookup(&HashMap::new(), KEYS), None);
    }
}
