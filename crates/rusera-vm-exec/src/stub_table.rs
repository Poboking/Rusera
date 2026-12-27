//! 引擎级函数屏蔽表的运行期位图（`proc/EngineFunctionPolicy.kt:70-105`）。
//!
//! 名字策略（`EngineFunctionPolicy::normalize` / `DEFAULT_DISABLED`）在
//! [`crate::EngineFunctionPolicy`]；本模块是其**运行期形态**：`Program.functions` 下标位图
//! + 实际命中的函数名。VM 每次 `_CALL` 走一次 `hit(index)`（一次布尔读 + 上界比较，零分配）。
//!
//! `FunctionNameSource` 是 L3 `code.Program` 的最小接口（函数数 + 原名，对应
//! `functionNamePeek().nameAt(i) ?: functions[i].name`）；本 lane 不依赖 L3 未合代码，
//! 由后续接线层提供适配器，不是空桩。
// 锚：proc/EngineFunctionPolicy.kt:70

use crate::EngineFunctionPolicy;

/// 函数名来源最小接口（对应 L3 `code.Program`，`EngineFunctionPolicy.kt:88-96`）。
pub trait FunctionNameSource {
    /// 函数下标总数（`Program.functions.size`）。
    fn function_count(&self) -> usize;
    /// 下标对应的函数原名（优先 peek 只要名字面，桥不通时退回物化名）。
    fn function_name(&self, index: usize) -> &str;
}

/// 屏蔽表运行期形态（`EngineFunctionPolicy.kt:70-76`）。
#[derive(Debug, Default)]
pub struct StubTable {
    /// 下标位图；`None` = 名字集为空（全部放行，查询退化为一次长度比较）。
    flags: Option<Vec<bool>>,
    /// 命中的函数名（`Program.functions` 里的原名，便于宿主上屏/记日志）。
    pub names: Vec<String>,
}

impl StubTable {
    /// 下标是否被屏蔽（`func_index` 由 VM 保证 ≥ 0；越界在调用点已抛，`EngineFunctionPolicy.kt:76`）。
    pub fn hit(&self, func_index: usize) -> bool {
        self.flags
            .as_ref()
            .and_then(|f| f.get(func_index))
            .copied()
            .unwrap_or(false)
    }

    /// 名字集为空（宿主关掉开关）时位图长度为 0，[`StubTable::hit`] 恒 false。
    pub fn is_empty(&self) -> bool {
        self.flags.is_none()
    }

    /// 按名匹配构建（`EngineFunctionPolicy.kt:88-104`）。
    ///
    /// 名字比较统一用 Unicode `to_uppercase()`，与 [`EngineFunctionPolicy::normalize`] 的
    /// 大写口径一致（而非仅 ASCII 折叠）；因此 `évatw`/`ÉVATW` 等非 ASCII 大小写也能命中。
    /// 名字集为空时返回零位图表。
    pub fn of(disabled: &[String], source: &dyn FunctionNameSource) -> Self {
        let wanted = EngineFunctionPolicy::normalize(disabled);
        if wanted.is_empty() {
            return Self::default();
        }
        let n = source.function_count();
        let mut flags: Option<Vec<bool>> = None;
        let mut names = Vec::new();
        for i in 0..n {
            let name = source.function_name(i);
            let folded = name.to_uppercase();
            if wanted.iter().any(|w| w == &folded) {
                let f = flags.get_or_insert_with(|| vec![false; n]);
                f[i] = true;
                names.push(name.to_string());
            }
        }
        Self { flags, names }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct VecSource {
        names: Vec<String>,
    }
    impl FunctionNameSource for VecSource {
        fn function_count(&self) -> usize {
            self.names.len()
        }
        fn function_name(&self, index: usize) -> &str {
            &self.names[index]
        }
    }

    #[test]
    fn empty_disabled_set_yields_empty_table() {
        let src = VecSource { names: vec!["BADAPPLE".to_string()] };
        let table = StubTable::of(&[], &src);
        assert!(table.is_empty());
        assert!(!table.hit(0));
        assert!(table.names.is_empty());
    }

    #[test]
    fn case_insensitive_match_marks_indices_and_records_names() {
        // 锚：proc/EngineFunctionPolicy.kt:95-102
        let src = VecSource {
            names: vec!["BADAPPLE".to_string(), "PRINTL".to_string(), "badapple".to_string()],
        };
        let table = StubTable::of(&["badapple".to_string()], &src);
        assert!(table.hit(0));
        assert!(!table.hit(1));
        assert!(table.hit(2));
        assert!(!table.hit(99)); // 越界安全 false
        assert_eq!(table.names, vec!["BADAPPLE".to_string(), "badapple".to_string()]);
    }

    #[test]
    fn no_match_yields_zero_length_bitmap() {
        // 锚：proc/EngineFunctionPolicy.kt:93-103（零命中时 flags 保持 null → BooleanArray(0)）。
        let src = VecSource { names: vec!["PRINTL".to_string(), "PRINTF".to_string()] };
        let table = StubTable::of(&["NOPE".to_string()], &src);
        assert!(!table.hit(0));
        assert!(!table.hit(1));
        assert!(table.names.is_empty());
        assert!(table.is_empty()); // 零命中 ⇒ 位图长度 0，hit 退化为一次长度比较
    }

    #[test]
    fn unicode_case_matching_agrees_with_policy_normalize() {
        let src = VecSource {
            names: vec![
                "ÉVATW".to_string(),
                "évATW".to_string(),
                "Évatw".to_string(),
                "EVATW".to_string(),
                "BADAPPLE".to_string(),
                "straße".to_string(),
                "STRASSE".to_string(),
            ],
        };
        let table = StubTable::of(
            &["évatw".to_string(), "STRASSE".to_string()],
            &src,
        );
        assert!(table.hit(0) && table.hit(1) && table.hit(2), "É/é Unicode 大小写均应命中");
        assert!(!table.hit(3), "无重音的 EVATW 不是 ÉVATW");
        assert!(!table.hit(4), "未列 BADAPPLE");
        assert!(table.hit(5) && table.hit(6), "Unicode uppercase ß→SS 两写法一致");
        assert_eq!(
            table.names,
            vec!["ÉVATW", "évATW", "Évatw", "straße", "STRASSE"]
        );
    }
}
