//! mod 纯逻辑层共享的确定性小工具（单一实现，避免各 registry 私有副本漂移）。

/// 键归一：去首尾空白后 Unicode 大写（与既有 scheduler/hook/event 口径一致）。
pub(crate) fn canonical_key(key: &str) -> String {
    key.trim().to_uppercase()
}

/// Levenshtein 编辑距离，按 Unicode 标量逐行滚动；供事件名/hook selector 诊断建议共用。
pub(crate) fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (na, nb) = (a.len(), b.len());
    if na == 0 {
        return nb;
    }
    if nb == 0 {
        return na;
    }
    let mut prev: Vec<usize> = (0..=nb).collect();
    for i in 1..=na {
        let mut cur = vec![i; nb + 1];
        for j in 1..=nb {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1)
                .min(cur[j - 1] + 1)
                .min(prev[j - 1] + cost);
        }
        prev = cur;
    }
    prev[nb]
}

/// 单调墙钟不可用/时钟早于 Unix epoch 时回落 0 的纳秒时钟（scheduler/hook 共用）。
pub(crate) fn clock_nanos() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_and_edit_distance_share_one_contract() {
        assert_eq!(canonical_key("  day_start \t"), "DAY_START");
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("", "abc"), 3);
        assert_eq!(levenshtein("事件", "亊件"), 1);
    }
}
