//! W28-L4 `expandRuntimeForm` 端口形态（Kotlin `ProcessRuntime.kt:1684-1703`、
//! 缓存常量 `:6894-6897`）。
//!
//! 完整展开链路 = `ErbLexer.analyseFormattedString` → `FormStringTerm.fromLexerStrForm`
//! → `term.getStrValue(evalContext)`，依赖 exec 内核词法与求值上下文（`vm.rs` 本 lane 禁改）。
//! 本模块落**纯缓存键/容量/解析端口与计数**：
//! - 键 = `(currentFunction, text)`，仅 `text.len() <= 512` 入缓存（`ProcessRuntime.kt:1685`）；
//! - 缓存只省**解析**，求值每次重做（运行期变量随语句变化，Kotlin 缓存的是 parsed term）；
//! - 上限 256 条（`RUNTIME_PARSE_CACHE_LIMIT`）。
//!
//! 内核侧实现 [`RuntimeFormParser`]（`Parsed` = 解析后的 FormStringTerm 类型）后，
//! 在 `expandRuntimeForm` 消费点调用 [`parse_runtime_form_cached`]；`getStrValue` 仍由
//! 内核求值层完成。当前不接 `vm.rs`，消费点接线见最终清单。
//!
//! L35-P3-1 复核（2026-12-27）：全仓零生产调用方（无任何 crate/`src` 引用本模块类型），
//! 仅保留模块自测作 Kotlin 缓存键/上限口径证据；`lib.rs` 已改 `#[cfg(test)] mod runtime_form;`
//! 并撤公开导出。将来 runtime 真接 `expandRuntimeForm` 时再提回生产并恢复导出。
#![forbid(unsafe_code)]

use std::collections::HashMap;

/// 缓存条目上限（`ProcessRuntime.kt:6894` `RUNTIME_PARSE_CACHE_LIMIT = 256`）。
pub const RUNTIME_PARSE_CACHE_LIMIT: usize = 256;
/// 可缓存文本最大长度（`ProcessRuntime.kt:6897` `RUNTIME_PARSE_CACHE_MAX_TEXT = 512`）。
pub const RUNTIME_PARSE_CACHE_MAX_TEXT: usize = 512;

/// 缓存键：当前函数作用域 + 原文（`RuntimeFormKey`，`ProcessRuntime.kt:1685`）。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RuntimeFormCacheKey {
    pub function: i64,
    pub text: String,
}

impl RuntimeFormCacheKey {
    pub fn new(function: i64, text: impl Into<String>) -> Self {
        Self {
            function,
            text: text.into(),
        }
    }
}

/// 解析产物缓存（泛型 `T` = 内核侧解析后的 FormStringTerm）。
#[derive(Debug)]
pub struct RuntimeFormParseCache<T> {
    entries: HashMap<RuntimeFormCacheKey, T>,
    parse_count: u64,
    limit: usize,
    max_text: usize,
}

impl<T> Default for RuntimeFormParseCache<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> RuntimeFormParseCache<T> {
    pub fn new() -> Self {
        Self::with_limits(RUNTIME_PARSE_CACHE_LIMIT, RUNTIME_PARSE_CACHE_MAX_TEXT)
    }

    pub fn with_limits(limit: usize, max_text: usize) -> Self {
        Self {
            entries: HashMap::new(),
            parse_count: 0,
            limit,
            max_text,
        }
    }

    /// 文本是否允许入缓存（长度闸，`ProcessRuntime.kt:1685`）。
    pub fn should_cache_text(&self, text: &str) -> bool {
        text.len() <= self.max_text
    }

    pub fn get(&self, function: i64, text: &str) -> Option<&T> {
        self.entries
            .get(&RuntimeFormCacheKey::new(function, text))
    }

    /// 登记解析产物；超长文本或缓存已满返回 `false`（不替换既有条目）。
    pub fn insert(&mut self, function: i64, text: &str, value: T) -> bool {
        if !self.should_cache_text(text) || self.entries.len() >= self.limit {
            return false;
        }
        self.entries
            .insert(RuntimeFormCacheKey::new(function, text), value);
        true
    }

    /// 未命中解析计数 +1（Kotlin `runtimeFormParseCount++`，`ProcessRuntime.kt:1695-1699`）。
    pub fn note_parse(&mut self) {
        self.parse_count += 1;
    }

    pub fn parse_count(&self) -> u64 {
        self.parse_count
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// 运行期格式化串解析端口（内核侧实现：ErbLexer + FormStringTerm）。
pub trait RuntimeFormParser {
    /// 解析产物类型（内核 FormStringTerm）。
    type Parsed;
    /// 解析错误类型。
    type Error;

    fn parse_form(&mut self, text: &str) -> Result<Self::Parsed, Self::Error>;
}

/// 缓存未命中时解析并登记；命中直接返回缓存项（`cache_hit = true`）。
///
/// 命中不增加 `parse_count`（Kotlin 命中走 `hit` 分支，`ProcessRuntime.kt:1686-1687`）；
/// 未命中解析成功后 `note_parse` 并尝试入缓存（超长/满则只返回不缓存）。
pub fn parse_runtime_form_cached<T, P>(
    cache: &mut RuntimeFormParseCache<T>,
    function: i64,
    text: &str,
    parser: &mut P,
) -> Result<(T, bool), P::Error>
where
    T: Clone,
    P: RuntimeFormParser<Parsed = T>,
{
    if let Some(hit) = cache.get(function, text) {
        return Ok((hit.clone(), true));
    }
    let parsed = parser.parse_form(text)?;
    cache.note_parse();
    cache.insert(function, text, parsed.clone());
    Ok((parsed, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubParser;
    impl RuntimeFormParser for StubParser {
        type Parsed = String;
        type Error = String;
        fn parse_form(&mut self, text: &str) -> Result<String, String> {
            Ok(format!("parsed:{text}"))
        }
    }

    #[test]
    fn cache_hit_avoids_reparse_and_count() {
        let mut cache = RuntimeFormParseCache::new();
        let mut parser = StubParser;
        let (v1, hit1) = parse_runtime_form_cached(&mut cache, 1, "a", &mut parser).unwrap();
        assert_eq!(v1, "parsed:a");
        assert!(!hit1);
        assert_eq!(cache.parse_count(), 1);
        let (v2, hit2) = parse_runtime_form_cached(&mut cache, 1, "a", &mut parser).unwrap();
        assert_eq!(v2, "parsed:a");
        assert!(hit2);
        assert_eq!(cache.parse_count(), 1);
    }

    #[test]
    fn function_scope_separates_keys() {
        let mut cache = RuntimeFormParseCache::new();
        let mut parser = StubParser;
        parse_runtime_form_cached(&mut cache, 1, "a", &mut parser).unwrap();
        let (_, hit) = parse_runtime_form_cached(&mut cache, 2, "a", &mut parser).unwrap();
        assert!(!hit);
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn long_text_not_cached_but_still_parsed() {
        let mut cache = RuntimeFormParseCache::<String>::with_limits(256, 4);
        let mut parser = StubParser;
        let long = "abcdefgh";
        let (v, hit) = parse_runtime_form_cached(&mut cache, 1, long, &mut parser).unwrap();
        assert_eq!(v, format!("parsed:{long}"));
        assert!(!hit);
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.parse_count(), 1);
    }

    #[test]
    fn cache_limit_drops_new_entries() {
        let mut cache = RuntimeFormParseCache::<String>::with_limits(1, 512);
        let mut parser = StubParser;
        parse_runtime_form_cached(&mut cache, 1, "a", &mut parser).unwrap();
        parse_runtime_form_cached(&mut cache, 1, "b", &mut parser).unwrap();
        assert_eq!(cache.len(), 1);
        assert!(cache.get(1, "a").is_some());
        assert!(cache.get(1, "b").is_none());
    }
}
