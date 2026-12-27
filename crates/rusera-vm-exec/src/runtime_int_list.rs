//! W28-L4 `ProcessRuntime` 余件：RETURNFORM 运行期逗号整数列表解析
//! （Kotlin `ProcessRuntime.kt:1714-1739`；C# `FunctionIdentifier.cs:3221-3239`）。
//!
//! 原版循环：`LexicalAnalyzer.Analyse(charStream, LexEndWith.Comma, None)` 取一段 →
//! `ReduceIntegerTerm(...EoL).GetIntValue` 求值 → `ShiftNext` 越过逗号 →
//! `SkipHalfSpace` 跳过半角空格（`FunctionIdentifier.cs:3225-3231`）。
//! 逗号只在括号/方括号嵌套深度 0 处断段（`LexicalAnalyzer.cs:836-840` `nestBracketS == 0`），
//! 字符串字面量内的逗号不断（`ReadString`，`LexicalAnalyzer.cs:865-868`）。
//!
//! 本模块只落**纯切段 + 求值端口**：表达式求值依赖 exec 内核（ExprParser/evalContext），
//! 而 `vm.rs`/`dispatch.rs` 本 lane 禁改，故以 [`RuntimeIntExprEvaluator`] 端口留给后续接线；
//! 内核侧实现该 trait 后即可在 RETURNFORM 消费点替换。空串 → 空列表（Kotlin 循环不进入）；
//! C# RETURNFORM 指令在 `list.Count == 0` 时补 0（`FunctionIdentifier.cs:3232-3235`），
//! 该补 0 属语句消费层，不在本纯函数内。
#![forbid(unsafe_code)]

/// 单段求值错误（端口实现方返回；不 panic）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeIntEvalError {
    pub segment: String,
    pub detail: String,
}

impl RuntimeIntEvalError {
    pub fn new(segment: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            segment: segment.into(),
            detail: detail.into(),
        }
    }

    /// 给调用方包 CodeEE 的统一文本；不实现通用 `Display`，避免每个错误类型各写一套格式。
    pub fn message(&self) -> String {
        format!("runtime int list segment {:?}: {}", self.segment, self.detail)
    }
}

/// 运行期整数表达式求值端口（exec 内核后续实现；`vm.rs` 禁改期先以端口存在）。
pub trait RuntimeIntExprEvaluator {
    fn eval_int_expr(&mut self, segment: &str) -> Result<i64, RuntimeIntEvalError>;
}

/// 顶层逗号切段（嵌套深度 0、引号外），并剥除每段前导半角空格（`SkipHalfSpace`）。
///
/// 与 C# 词法同形的要点：`(`/`[` 增深、`)`/`]` 减深；双/单引号内逗号不切；
/// 段首 `' '`（U+0020）跳过。末尾尾随逗号产生的空段丢弃（Kotlin 循环在逗号后
/// `ShiftNext` 到 EOS 即退出，不评估尾空段）；中间空段保留（`"1,,2"` 的空段会被求值）。
pub fn split_runtime_int_segments(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == '\\' && i + 1 < chars.len() {
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            ',' if depth == 0 => {
                let raw: String = chars[start..i].iter().collect();
                out.push(raw.trim_start_matches(' ').to_string());
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let tail: String = chars[start..].iter().collect();
    out.push(tail.trim_start_matches(' ').to_string());
    // 尾随逗号（允许其后只有半角空格）产生的尾空段丢弃。
    if text.trim_end_matches(' ').ends_with(',') {
        if let Some(last) = out.last() {
            if last.is_empty() {
                out.pop();
            }
        }
    }
    out
}

/// 逐段求值（解析一段求值一段，求值异常出现时点与 Kotlin 旧顺序一致，
/// 见 `ProcessRuntime.kt:1722-1729`）。
pub fn parse_runtime_int_list_with<E>(
    text: &str,
    evaluator: &mut E,
) -> Result<Vec<i64>, RuntimeIntEvalError>
where
    E: RuntimeIntExprEvaluator,
{
    let segments = split_runtime_int_segments(text);
    let mut values = Vec::with_capacity(segments.len());
    for segment in &segments {
        values.push(evaluator.eval_int_expr(segment)?);
    }
    Ok(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_top_level_commas_and_strips_leading_spaces() {
        assert_eq!(split_runtime_int_segments("1, 2 ,3"), vec!["1", "2 ", "3"]);
        assert_eq!(split_runtime_int_segments("1,2,3"), vec!["1", "2", "3"]);
    }

    #[test]
    fn commas_inside_brackets_and_quotes_are_not_separators() {
        assert_eq!(split_runtime_int_segments("F(1,2),3"), vec!["F(1,2)", "3"]);
        assert_eq!(split_runtime_int_segments("A[1,2],9"), vec!["A[1,2]", "9"]);
        assert_eq!(split_runtime_int_segments("\"a,b\",2"), vec!["\"a,b\"", "2"]);
    }

    #[test]
    fn empty_and_trailing_comma_semantics() {
        assert_eq!(split_runtime_int_segments(""), Vec::<String>::new());
        assert_eq!(split_runtime_int_segments("1,"), vec!["1"]);
        assert_eq!(split_runtime_int_segments("1, "), vec!["1"]);
        // 中间空段保留（Kotlin 会对空段走一次 ReduceIntegerTerm）。
        assert_eq!(split_runtime_int_segments("1,,2"), vec!["1", "", "2"]);
    }

    struct StubEval;
    impl RuntimeIntExprEvaluator for StubEval {
        fn eval_int_expr(&mut self, segment: &str) -> Result<i64, RuntimeIntEvalError> {
            segment
                .trim()
                .parse::<i64>()
                .map_err(|e| RuntimeIntEvalError::new(segment, e.to_string()))
        }
    }

    #[test]
    fn parse_list_evaluates_each_segment_in_order() {
        let mut eval = StubEval;
        assert_eq!(parse_runtime_int_list_with("1, 2, 3", &mut eval).unwrap(), vec![1, 2, 3]);
        assert_eq!(parse_runtime_int_list_with("", &mut eval).unwrap(), Vec::<i64>::new());
        let err = parse_runtime_int_list_with("1,bad", &mut eval).unwrap_err();
        assert_eq!(err.segment, "bad");
    }
}
