//! Compatibility boundary for .NET-style regex semantics shared by the pure
//! builtins (REPLACE / STRCOUNT) and the exec kernel (REGEXPMATCH / FINDELEMENT).
//!
//! Ordinary patterns stay on Rust regex (linear-time, Unicode classes aligned
//! with .NET predefined classes). Patterns using positive/negative look-around
//! are delegated to fancy-regex 0.22, which implements .NET-compatible
//! backtracking assertions. Unsupported or difference-prone constructs are
//! still rejected by name; nothing is silently rewritten or approximated.
//!
//! .NET numbers unnamed capture groups before named ones (`(?<b>x)(y)` has
//! group 1 = `(y)`, group 2 = `b`); both backends number captures by opening
//! parenthesis. [`DotNetGroupMap`] bridges the two so replacement expansion and
//! REGEXPMATCH write groups in .NET order.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use fancy_regex::Regex as FancyRegex;
use regex::Regex as FastRegex;

/// 4.981 `RegexFactory.cs:6-27` 的进程内缓存上限：只缓存编译成功的不可变正则。
const REGEX_CACHE_LIMIT: usize = 256;
const CLASS_UNTERMINATED: i32 = i32::MIN;

#[derive(Debug, PartialEq, Eq)]
pub enum CompileError {
    Unsupported(&'static str),
    Syntax(String),
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(feature) => write!(f, "不支持的 .NET 正则特性（{feature}）"),
            Self::Syntax(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for CompileError {}

/// .NET 正则的组编号映射：`to_backend[dotNetNum] = 后端捕获组下标`。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DotNetGroupMap {
    to_backend: Vec<usize>,
    named: HashMap<String, usize>,
}

impl DotNetGroupMap {
    /// 从后端编译出的捕获组名表（下标 = 后端捕获组下标，0 组为 `None`）建立 .NET 编号：
    /// 未命名捕获组按后端出现序先编 1..U，命名组按首次出现序接编 U+1..。
    fn from_capture_names<'a>(
        names: impl Iterator<Item = Option<&'a str>>,
    ) -> Result<Self, CompileError> {
        let mut unnamed: Vec<usize> = Vec::new();
        let mut named_order: Vec<(String, usize)> = Vec::new();
        for (idx, name) in names.enumerate().skip(1) {
            match name {
                Some(name) => {
                    if named_order.iter().any(|(known, _)| known == name) {
                        // Kotlin/Java Pattern 拒绝同名多组；fancy 后端会接受，但多槽语义
                        // 不等价于 .NET 的合并组，必须显式拒绝而非静默丢捕获。
                        return Err(CompileError::Syntax(format!(
                            "duplicate capture group name: {name}"
                        )));
                    }
                    named_order.push((name.to_string(), idx));
                }
                None => unnamed.push(idx),
            }
        }
        let unnamed_count = unnamed.len();
        let total = 1 + unnamed_count + named_order.len();
        let mut to_backend = vec![0usize; total];
        for (k, &idx) in unnamed.iter().enumerate() {
            to_backend[1 + k] = idx;
        }
        for (k, (_, idx)) in named_order.iter().enumerate() {
            to_backend[1 + unnamed_count + k] = *idx;
        }
        let mut named = HashMap::with_capacity(named_order.len().saturating_mul(2));
        for (name, idx) in named_order {
            named.insert(name, idx);
        }
        Ok(DotNetGroupMap { to_backend, named })
    }

    /// 组数，含 0 组（对应 .NET `Regex.GetGroupNumbers().Length`）。
    pub fn count(&self) -> usize {
        self.to_backend.len()
    }

    /// .NET 组号 → 后端捕获组下标（0 组映射到 0）。
    pub fn backend_index(&self, dotnet_group: usize) -> Option<usize> {
        self.to_backend.get(dotnet_group).copied()
    }

    /// 命名组 → 后端捕获组下标。
    pub fn named_backend_index(&self, name: &str) -> Option<usize> {
        self.named.get(name).copied()
    }
}


fn skip_char_class(p: &[char], open: usize) -> usize {
    let mut i = open + 1;
    if i < p.len() && p[i] == '^' {
        i += 1;
    }
    let mut depth = 1i32;
    let mut first = true;
    while i < p.len() && depth > 0 {
        let step = char_class_step(p, i, first);
        if step == CLASS_UNTERMINATED {
            return p.len();
        }
        if step < 0 {
            depth += 1;
            i -= step as usize;
        } else if step == 0 {
            depth -= 1;
            i += 1;
        } else {
            i += step as usize;
        }
        first = false;
    }
    if depth == 0 {
        i
    } else {
        p.len()
    }
}

/// 字符类内单字符步进编码：正数 = 前进 N；负数 = 嵌套 `[`（前进 -N 且深度 +1）；
/// 0 = 闭合 `]`（前进 1 且深度 -1）；[CLASS_UNTERMINATED] = POSIX 类未闭合。
fn char_class_step(p: &[char], i: usize, first: bool) -> i32 {
    let c = p[i];
    let has_next = i + 1 < p.len();
    if c == '\\' {
        2
    } else if first && c == ']' {
        1
    } else if c == '[' && has_next && p[i + 1] == ':' {
        let mut j = i + 2;
        let mut found = None;
        while j + 1 < p.len() {
            if p[j] == ':' && p[j + 1] == ']' {
                found = Some(j + 2);
                break;
            }
            j += 1;
        }
        match found {
            Some(end) => (end - i) as i32,
            None => CLASS_UNTERMINATED,
        }
    } else if c == '[' && has_next {
        -1
    } else if c == ']' {
        0
    } else {
        1
    }
}


enum RegexBackend {
    Fast(FastRegex),
    Fancy(FancyRegex),
}

/// One compiled pattern plus its .NET group-number mapping.
pub struct CompiledRegex {
    backend: RegexBackend,
    meta: DotNetGroupMap,
}

#[derive(Clone, Copy)]
pub struct GroupMatch<'a> {
    text: &'a str,
    start: usize,
    end: usize,
}

impl<'a> GroupMatch<'a> {
    pub fn as_str(self) -> &'a str {
        self.text
    }
    pub fn start(self) -> usize {
        self.start
    }
    pub fn end(self) -> usize {
        self.end
    }
}

/// Backend-neutral capture view shared by replacement expansion and exec writes.
pub enum CapturesView<'a, 'h> {
    Fast(&'a regex::Captures<'h>),
    Fancy(&'a fancy_regex::Captures<'h, str>),
}

impl<'a, 'h> CapturesView<'a, 'h> {
    pub fn get(&self, index: usize) -> Option<GroupMatch<'h>> {
        match self {
            Self::Fast(caps) => caps.get(index).map(|m| GroupMatch {
                text: m.as_str(),
                start: m.start(),
                end: m.end(),
            }),
            Self::Fancy(caps) => caps.get(index).map(|m| GroupMatch {
                text: m.as_str(),
                start: m.start(),
                end: m.end(),
            }),
        }
    }

    pub fn name(&self, name: &str) -> Option<GroupMatch<'h>> {
        match self {
            Self::Fast(caps) => caps.name(name).map(|m| GroupMatch {
                text: m.as_str(),
                start: m.start(),
                end: m.end(),
            }),
            Self::Fancy(caps) => caps.name(name).map(|m| GroupMatch {
                text: m.as_str(),
                start: m.start(),
                end: m.end(),
            }),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Fast(caps) => caps.len(),
            Self::Fancy(caps) => caps.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl CompiledRegex {
    pub fn group_map(&self) -> &DotNetGroupMap {
        &self.meta
    }

    pub fn group_count(&self) -> usize {
        self.meta.count()
    }

    /// 首个匹配的 UTF-8 字节区间。回溯引擎的运行时错误以字符串返回。
    pub fn find_span(&self, input: &str) -> Result<Option<(usize, usize)>, String> {
        match &self.backend {
            RegexBackend::Fast(re) => Ok(re.find(input).map(|m| (m.start(), m.end()))),
            RegexBackend::Fancy(re) => re
                .find(input)
                .map(|found| found.map(|m| (m.start(), m.end())))
                .map_err(|e| e.to_string()),
        }
    }

    /// 非重叠匹配逐个回调（供 REGEXPMATCH 计数 + 按需要写组共用一遍扫描）。
    pub fn for_each_captures<F>(&self, input: &str, mut f: F) -> Result<(), String>
    where
        F: FnMut(&CapturesView<'_, '_>) -> Result<(), String>,
    {
        match &self.backend {
            RegexBackend::Fast(re) => {
                for caps in re.captures_iter(input) {
                    f(&CapturesView::Fast(&caps))?;
                }
            }
            RegexBackend::Fancy(re) => {
                for caps in re.captures_iter(input) {
                    let caps = caps.map_err(|e| e.to_string())?;
                    f(&CapturesView::Fancy(&caps))?;
                }
            }
        }
        Ok(())
    }

    /// Non-overlapping match count. Backtracking errors (e.g. the crate's
    /// backtrack limit) are returned to the caller as typed CodeEE text instead
    /// of being miscounted as zero matches.
    pub fn count_matches(&self, input: &str) -> Result<usize, String> {
        match &self.backend {
            RegexBackend::Fast(re) => Ok(re.find_iter(input).count()),
            RegexBackend::Fancy(re) => {
                let mut n = 0usize;
                for found in re.find_iter(input) {
                    found.map_err(|e| e.to_string())?;
                    n += 1;
                }
                Ok(n)
            }
        }
    }

    /// `.NET Regex.Replace(input, replacement)`：模板只解析一次，展开结果不再二次展开。
    pub fn replace_all_dotnet(&self, input: &str, replacement: &str) -> Result<String, ReplaceError> {
        let tokens = parse_replacement(replacement, &self.meta)?;
        let mut out = String::with_capacity(input.len());
        let mut last = 0usize;
        let mut had_match = false;
        self.for_each_captures(input, |caps| {
            let Some(whole) = caps.get(0) else {
                return Ok(());
            };
            out.push_str(&input[last..whole.start()]);
            expand_tokens(&tokens, &self.meta, input, caps, &mut out);
            last = whole.end();
            had_match = true;
            Ok(())
        })
        .map_err(ReplaceError::Engine)?;
        if !had_match {
            return Ok(input.to_string());
        }
        out.push_str(&input[last..]);
        Ok(out)
    }
}

/// Returns true when the pattern needs the fancy (backtracking) backend.
///
/// 同时按字面语法拒绝跨后端语义可疑的 .NET 特性。`x` 内联选项作用域会被跟踪，
/// 避免把注释/空白里的括号、反斜杠误判为真实分组或反向引用。
fn check_supported(pattern: &str) -> Result<bool, CompileError> {
    let p: Vec<char> = pattern.chars().collect();
    let mut i = 0usize;
    let mut needs_fancy = false;
    let mut x_scope: Vec<bool> = vec![false];

    while i < p.len() {
        let x = *x_scope.last().unwrap_or(&false);
        let c = p[i];
        if c == '\\' {
            let Some(&next) = p.get(i + 1) else {
                break;
            };
            match next {
                '1'..='9' => {
                    return Err(CompileError::Unsupported("反向引用 \\1..\\9"));
                }
                'k' => {
                    return Err(CompileError::Unsupported("命名反向引用 \\k<name>"));
                }
                'Q' => {
                    return Err(CompileError::Unsupported("\\Q...\\E 字面引用"));
                }
                'G' => {
                    return Err(CompileError::Unsupported("\\G 连续锚点"));
                }
                'Z' => {
                    return Err(CompileError::Unsupported("\\Z 行尾锚点"));
                }
                _ => {}
            }
            i += 2;
            continue;
        }

        if x && c == '#' {
            i += 1;
            while i < p.len() && p[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if x && c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '[' {
            i = skip_char_class(&p, i);
            continue;
        }
        if c == ')' {
            if x_scope.len() > 1 {
                x_scope.pop();
            }
            i += 1;
            continue;
        }
        if c != '(' {
            i += 1;
            continue;
        }
        if p.get(i + 1) != Some(&'?') {
            x_scope.push(x);
            i += 1;
            continue;
        }
        let Some(&kind) = p.get(i + 2) else {
            i += 1;
            continue;
        };
        match kind {
            '=' | '!' => {
                needs_fancy = true;
                x_scope.push(x);
                i += 1;
            }
            '>' => {
                return Err(CompileError::Unsupported("原子组 (?>...)"));
            }
            '(' => {
                return Err(CompileError::Unsupported("条件组 (?(...)...)"));
            }
            '#' => {
                return Err(CompileError::Unsupported("注释组 (?#...)"));
            }
            '\'' => {
                return Err(CompileError::Unsupported("(?'name'...) 命名组语法"));
            }
            'P' => {
                return Err(CompileError::Unsupported("(?P<name>...) Python 命名组语法"));
            }
            ':' => {
                x_scope.push(x);
                i += 1;
            }
            '<' => match p.get(i + 3) {
                Some('=') | Some('!') => {
                    needs_fancy = true;
                    x_scope.push(x);
                    i += 1;
                }
                Some(_) => {
                    let Some(rel_end) = p[i + 3..].iter().position(|&c| c == '>') else {
                        // Let the backend report the unterminated group.
                        i += 1;
                        continue;
                    };
                    let name: String = p[i + 3..i + 3 + rel_end].iter().collect();
                    if name.contains('-') {
                        return Err(CompileError::Unsupported("平衡组 (?<name1-name2>...)"));
                    }
                    x_scope.push(x);
                    i = i + 3 + rel_end + 1;
                }
                None => {
                    i += 1;
                }
            },
            _ => {
                // Inline flags: only the subset shared with .NET is accepted.
                // 'n' (explicit capture), 'U', 'R', etc. must not silently
                // acquire Rust-only semantics.
                let mut j = i + 2;
                let mut enabled = true;
                let mut new_x = x;
                loop {
                    match p.get(j) {
                        Some(':') | Some(')') | None => break,
                        Some('-') => {
                            enabled = false;
                            j += 1;
                        }
                        Some(&flag) if matches!(flag, 'i' | 'm' | 's' | 'x') => {
                            if flag == 'x' {
                                new_x = enabled;
                            }
                            j += 1;
                        }
                        Some(_) => {
                            return Err(CompileError::Unsupported(
                                "内联选项（仅支持 i/m/s/x/- 子集）",
                            ));
                        }
                    }
                }
                match p.get(j) {
                    Some(':') => {
                        x_scope.push(new_x);
                        i = j + 1;
                    }
                    Some(')') => {
                        if let Some(top) = x_scope.last_mut() {
                            *top = new_x;
                        }
                        i = j + 1;
                    }
                    _ => {
                        i += 1;
                    }
                }
            }
        }
    }

    Ok(needs_fancy)
}

pub fn compile(pattern: &str) -> Result<CompiledRegex, CompileError> {
    let needs_fancy = check_supported(pattern)?;
    let (backend, meta) = if needs_fancy {
        let re = FancyRegex::new(pattern).map_err(|e| CompileError::Syntax(e.to_string()))?;
        let meta = DotNetGroupMap::from_capture_names(re.capture_names())?;
        (RegexBackend::Fancy(re), meta)
    } else {
        let re = FastRegex::new(pattern).map_err(|e| CompileError::Syntax(e.to_string()))?;
        let meta = DotNetGroupMap::from_capture_names(re.capture_names())?;
        (RegexBackend::Fast(re), meta)
    };
    Ok(CompiledRegex { backend, meta })
}

struct CacheEntry {
    last_used: u64,
    re: Rc<CompiledRegex>,
}

struct RegexCache {
    tick: u64,
    entries: HashMap<String, CacheEntry>,
}

impl RegexCache {
    fn new() -> Self {
        Self {
            tick: 0,
            entries: HashMap::new(),
        }
    }

    fn get_or_compile(&mut self, pattern: &str) -> Result<Rc<CompiledRegex>, CompileError> {
        if let Some(entry) = self.entries.get_mut(pattern) {
            self.tick += 1;
            entry.last_used = self.tick;
            return Ok(Rc::clone(&entry.re));
        }
        let re = Rc::new(compile(pattern)?);
        if self.entries.len() >= REGEX_CACHE_LIMIT {
            if let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            {
                self.entries.remove(&oldest);
            }
        }
        self.tick += 1;
        self.entries.insert(
            pattern.to_string(),
            CacheEntry {
                last_used: self.tick,
                re: Rc::clone(&re),
            },
        );
        Ok(re)
    }
}

thread_local! {
    static REGEX_CACHE: RefCell<RegexCache> = RefCell::new(RegexCache::new());
}

/// 进程内（线程本地）有界 LRU 256 缓存：REPLACE / STRCOUNT / REGEXPMATCH /
/// FINDELEMENT 共用。只缓存编译成功的不可变正则，错误照常返回。
pub fn compile_cached(pattern: &str) -> Result<Rc<CompiledRegex>, CompileError> {
    REGEX_CACHE.with(|cache| cache.borrow_mut().get_or_compile(pattern))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ReplToken {
    Lit(String),
    Group(usize),
    WholeMatch,
    Prefix,
    Suffix,
    Input,
    LastGroup,
}

#[derive(Debug)]
pub enum ReplaceError {
    TemplateOverflow(String),
    Engine(String),
}

impl ReplaceError {
    pub fn message(&self, fn_name: &str) -> String {
        match self {
            Self::TemplateOverflow(digits) => {
                format!("{fn_name}函数: 替换串中的组号超出上限({digits})")
            }
            Self::Engine(detail) => {
                format!("{fn_name}函数: 第2参数正则表达式执行失败: {detail}")
            }
        }
    }
}

fn flush_lit(out: &mut Vec<ReplToken>, lit: &mut String) {
    if !lit.is_empty() {
        out.push(ReplToken::Lit(std::mem::take(lit)));
    }
}

fn emit_token(out: &mut Vec<ReplToken>, lit: &mut String, token: ReplToken) {
    flush_lit(out, lit);
    out.push(token);
}

fn parse_group_number(digits: &str) -> Result<usize, ReplaceError> {
    let mut value: u64 = 0;
    for ch in digits.chars() {
        value = value
            .saturating_mul(10)
            .saturating_add((ch as u64).saturating_sub('0' as u64));
        if value > i32::MAX as u64 {
            return Err(ReplaceError::TemplateOverflow(digits.to_string()));
        }
    }
    Ok(value as usize)
}

fn parse_replacement(
    replacement: &str,
    meta: &DotNetGroupMap,
) -> Result<Vec<ReplToken>, ReplaceError> {
    let chars: Vec<char> = replacement.chars().collect();
    let mut out = Vec::new();
    let mut lit = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c != '$' || i + 1 >= chars.len() {
            lit.push(c);
            i += 1;
            continue;
        }
        match chars[i + 1] {
            '$' => {
                lit.push('$');
                i += 2;
            }
            '&' => {
                emit_token(&mut out, &mut lit, ReplToken::WholeMatch);
                i += 2;
            }
            '`' => {
                emit_token(&mut out, &mut lit, ReplToken::Prefix);
                i += 2;
            }
            '\'' => {
                emit_token(&mut out, &mut lit, ReplToken::Suffix);
                i += 2;
            }
            '_' => {
                emit_token(&mut out, &mut lit, ReplToken::Input);
                i += 2;
            }
            '+' => {
                emit_token(&mut out, &mut lit, ReplToken::LastGroup);
                i += 2;
            }
            '{' => {
                let close = chars[i + 2..]
                    .iter()
                    .position(|&c| c == '}')
                    .map(|rel| i + 2 + rel);
                let Some(close) = close else {
                    lit.extend(chars[i..].iter());
                    break;
                };
                let body: String = chars[i + 2..close].iter().collect();
                let raw: String = chars[i..=close].iter().collect();
                if body.is_empty() {
                    lit.push_str(&raw);
                } else if body.chars().all(|c| c.is_ascii_digit()) {
                    let num = parse_group_number(&body)?;
                    match meta.backend_index(num) {
                        Some(idx) if num < meta.count() => {
                            emit_token(&mut out, &mut lit, ReplToken::Group(idx));
                        }
                        _ => lit.push_str(&raw),
                    }
                } else if let Some(idx) = meta.named_backend_index(&body) {
                    emit_token(&mut out, &mut lit, ReplToken::Group(idx));
                } else {
                    lit.push_str(&raw);
                }
                i = close + 1;
            }
            '0'..='9' => {
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                let digits: String = chars[i + 1..j].iter().collect();
                let num = parse_group_number(&digits)?;
                if num < meta.count() {
                    let idx = meta.backend_index(num).unwrap_or(0);
                    emit_token(&mut out, &mut lit, ReplToken::Group(idx));
                } else {
                    lit.extend(chars[i..j].iter());
                }
                i = j;
            }
            _ => {
                lit.push('$');
                i += 1;
            }
        }
    }
    flush_lit(&mut out, &mut lit);
    Ok(out)
}

fn append_group(out: &mut String, caps: &CapturesView<'_, '_>, index: usize) {
    if let Some(m) = caps.get(index) {
        out.push_str(m.as_str());
    }
}

fn expand_tokens(
    tokens: &[ReplToken],
    meta: &DotNetGroupMap,
    input: &str,
    caps: &CapturesView<'_, '_>,
    out: &mut String,
) {
    for token in tokens {
        match token {
            ReplToken::Lit(text) => out.push_str(text),
            ReplToken::Group(index) => append_group(out, caps, *index),
            ReplToken::WholeMatch => {
                if let Some(m) = caps.get(0) {
                    out.push_str(m.as_str());
                }
            }
            ReplToken::Prefix => {
                if let Some(m) = caps.get(0) {
                    out.push_str(&input[..m.start()]);
                }
            }
            ReplToken::Suffix => {
                if let Some(m) = caps.get(0) {
                    out.push_str(&input[m.end()..]);
                }
            }
            ReplToken::Input => out.push_str(input),
            ReplToken::LastGroup => {
                if meta.count() <= 1 {
                    if let Some(m) = caps.get(0) {
                        out.push_str(m.as_str());
                    }
                } else if let Some(idx) = meta.backend_index(meta.count() - 1) {
                    append_group(out, caps, idx);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_fast(re: &CompiledRegex) -> bool {
        matches!(re.backend, RegexBackend::Fast(_))
    }

    fn is_fancy(re: &CompiledRegex) -> bool {
        matches!(re.backend, RegexBackend::Fancy(_))
    }

    #[test]
    fn accepts_shared_syntax_and_routes_lookaround_to_fancy_backend() {
        for ok in ["(?i)abc", "(?:a)(b)", "(?<x>a)", "(?i:a|b)", "[()\\]]+", "(?<b>x)(y)"] {
            assert!(is_fast(&compile(ok).unwrap()), "{ok}");
        }
        for ok in ["(?=a)", "(?!a)", "(?<=a)", "(?<!a)", "(?=.*\\bW1\\b).*$"] {
            assert!(is_fancy(&compile(ok).unwrap()), "{ok}");
        }
        for (bad, needle) in [
            ("(?>a)", "原子组"),
            ("(?(1)a|b)", "条件组"),
            ("(a)\\1", "反向引用"),
            ("(?<x>a)\\k<x>", "命名反向引用"),
            ("(?n)a", "内联选项"),
        ] {
            match compile(bad) {
                Err(CompileError::Unsupported(msg)) => assert!(msg.contains(needle), "{bad}: {msg}"),
                _ => panic!("{bad}: expected named unsupported error"),
            }
        }
    }

    #[test]
    fn dotnet_group_numbering_puts_unnamed_before_named() {
        let re = compile("(?<b>x)(y)").unwrap();
        let map = re.group_map();
        assert_eq!(map.count(), 3);
        assert_eq!(map.backend_index(0), Some(0));
        // backend: opening-paren order -> 1 = (?<b>x), 2 = (y)
        assert_eq!(map.backend_index(1), Some(2));
        assert_eq!(map.backend_index(2), Some(1));
        assert_eq!(map.named_backend_index("b"), Some(1));

        let re = compile("(?:(a))(?<n>b)(c)").unwrap();
        let map = re.group_map();
        assert_eq!(map.count(), 4);
        // backend: 1 = (a), 2 = (?<n>b), 3 = (c); .NET: 1 = (a), 2 = (c), 3 = n
        assert_eq!(map.backend_index(1), Some(1));
        assert_eq!(map.backend_index(2), Some(3));
        assert_eq!(map.backend_index(3), Some(2));
        assert_eq!(map.named_backend_index("n"), Some(2));

        // Non-capturing groups, flags, lookaround and character classes are skipped.
        let re = compile("[(](?i:a)(?=x)(?<=y)(?<name>z)(q)").unwrap();
        let map = re.group_map();
        assert_eq!(map.count(), 3);
        assert_eq!(map.backend_index(1), Some(2));
        assert_eq!(map.backend_index(2), Some(1));
        assert_eq!(map.named_backend_index("name"), Some(1));
    }

    #[test]
    fn group_map_follows_compiled_captures_under_x_mode_and_comments() {
        let re = compile("(?x) # (?<ghost>x)\n(?<b>a)(c)").unwrap();
        let map = re.group_map();
        assert_eq!(map.count(), 3);
        assert_eq!(map.backend_index(1), Some(2));
        assert_eq!(map.backend_index(2), Some(1));
        assert_eq!(map.named_backend_index("b"), Some(1));
        assert_eq!(map.named_backend_index("ghost"), None);
        assert_eq!(re.replace_all_dotnet("ac", "$1-$2-${b}").unwrap(), "c-a-a");

        // Atomic-looking text inside an x-mode comment is not a real construct.
        assert!(compile("(?x)# (?>a)\n(a)").is_ok());
        // x is scoped to (?x:...) and reverts after its closing parenthesis.
        let re = compile("(?x:(?<a>x)(y)) (z)").unwrap();
        assert_eq!(re.group_count(), 4);
        assert_eq!(re.replace_all_dotnet("xy z", "$1-$2-$3-${a}").unwrap(), "y-z-x-x");
    }

    #[test]
    fn duplicate_named_groups_are_rejected_by_both_backends() {
        // Java/Kotlin 的 Pattern 与 Rust regex-syntax 都拒绝同名捕获组；显式钉死，
        // 避免 fancy 后端意外接受后按“首次出现”静默丢捕获。
        assert!(compile("(?<x>a)|(?<x>b)").is_err());
        assert!(compile("(?=a)(?<x>a)|(?<x>b)").is_err());
    }

    #[test]
    fn lookaround_counts_and_replaces_like_dotnet() {
        let positive = compile("(?i)(?=.*\\bW1\\b).*$|(?=.*\\bW2\\b).*$").unwrap();
        assert_eq!(positive.count_matches("please W1 now"), Ok(1));
        assert_eq!(positive.count_matches("hello w2 world"), Ok(1));
        assert_eq!(positive.count_matches("nothing relevant here"), Ok(0));
        let look = compile("(?=a)").unwrap();
        assert_eq!(look.replace_all_dotnet("aa", "x").unwrap(), "xaxa");
        let behind = compile("(?<=a)").unwrap();
        assert_eq!(behind.replace_all_dotnet("aa", "x").unwrap(), "axax");
        assert_eq!(compile("(?!z)").unwrap().count_matches("abc"), Ok(4)); // includes end position, matches .NET
    }

    #[test]
    fn replacement_template_overflow_fails_even_without_matches() {
        let re = compile("zzz").unwrap();
        for bad in ["${999999999999}", "$999999999999", "$999999999999999999999999999999"] {
            let err = re.replace_all_dotnet("abc", bad).unwrap_err();
            assert!(err.message("REPLACE").contains("替换串中的组号超出上限"), "{bad}");
        }
        let re = compile("(?<b>x)(y)").unwrap();
        assert_eq!(re.replace_all_dotnet("xy", "$1-$2-${b}-$+").unwrap(), "y-x-x-x");
        assert_eq!(
            re.replace_all_dotnet("xy", "${+0}-${}-${missing}-${x").unwrap(),
            "${+0}-${}-${missing}-${x"
        );
    }
}