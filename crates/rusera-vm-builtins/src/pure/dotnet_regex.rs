//! Compatibility boundary for .NET-style regexes used by REPLACE / STRCOUNT.
//!
//! Ordinary patterns stay on Rust regex (linear-time, Unicode classes aligned with
//! .NET predefined classes). Patterns using positive/negative look-around are
//! delegated to fancy-regex 0.22, which implements .NET-compatible backtracking
//! assertions. Unsupported or difference-prone constructs are still rejected by
//! name; nothing is silently rewritten or approximated.

use fancy_regex::Regex as FancyRegex;
use regex::Regex as FastRegex;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum CompileError {
    Unsupported(&'static str),
    Syntax(String),
}

/// One compiled pattern. Fast keeps the linear-time engine for normal patterns;
/// Fancy is selected only when look-around is present.
pub(super) enum CompiledRegex {
    Fast(FastRegex),
    Fancy(FancyRegex),
}

#[derive(Clone, Copy)]
pub(super) struct GroupMatch<'a> {
    text: &'a str,
    start: usize,
    end: usize,
}

impl<'a> GroupMatch<'a> {
    pub(super) fn as_str(self) -> &'a str {
        self.text
    }
    pub(super) fn start(self) -> usize {
        self.start
    }
    pub(super) fn end(self) -> usize {
        self.end
    }
}

/// Backend-neutral capture view for the .NET replacement-language expander.
pub(super) enum CapturesView<'a, 'h> {
    Fast(&'a regex::Captures<'h>),
    Fancy(&'a fancy_regex::Captures<'h, str>),
}

impl<'a, 'h> CapturesView<'a, 'h> {
    pub(super) fn get(&self, index: usize) -> Option<GroupMatch<'h>> {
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

    pub(super) fn name(&self, name: &str) -> Option<GroupMatch<'h>> {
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

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Fast(caps) => caps.len(),
            Self::Fancy(caps) => caps.len(),
        }
    }
}

impl CompiledRegex {
    pub(super) fn has_capture_name(&self, name: &str) -> bool {
        match self {
            Self::Fast(re) => re.capture_names().flatten().any(|n| n == name),
            Self::Fancy(re) => re.capture_names().flatten().any(|n| n == name),
        }
    }

    /// Non-overlapping match count. Backtracking errors (e.g. the crate's
    /// backtrack limit) are returned to the caller as typed CodeEE text instead
    /// of being miscounted as zero matches.
    pub(super) fn count_matches(&self, input: &str) -> Result<usize, String> {
        match self {
            Self::Fast(re) => Ok(re.find_iter(input).count()),
            Self::Fancy(re) => {
                let mut n = 0usize;
                for found in re.find_iter(input) {
                    found.map_err(|e| e.to_string())?;
                    n += 1;
                }
                Ok(n)
            }
        }
    }

    pub(super) fn replace_all_with<F>(&self, input: &str, mut render: F) -> Result<String, String>
    where
        F: FnMut(&CapturesView<'_, '_>) -> String,
    {
        match self {
            Self::Fast(re) => {
                let out = re.replace_all(input, |caps: &regex::Captures<'_>| {
                    render(&CapturesView::Fast(caps))
                });
                Ok(out.into_owned())
            }
            Self::Fancy(re) => {
                let out = re
                    .try_replacen(input, 0, |caps: &fancy_regex::Captures<'_, str>| {
                        render(&CapturesView::Fancy(caps))
                    })
                    .map_err(|e| e.to_string())?;
                Ok(out.into_owned())
            }
        }
    }
}

pub(super) fn compile(pattern: &str) -> Result<CompiledRegex, CompileError> {
    let needs_fancy = check_supported(pattern)?;
    if needs_fancy {
        FancyRegex::new(pattern)
            .map(CompiledRegex::Fancy)
            .map_err(|e| CompileError::Syntax(e.to_string()))
    } else {
        FastRegex::new(pattern)
            .map(CompiledRegex::Fast)
            .map_err(|e| CompileError::Syntax(e.to_string()))
    }
}

/// Returns true when the pattern needs the fancy (backtracking) backend.
fn check_supported(pattern: &str) -> Result<bool, CompileError> {
    let bytes = pattern.as_bytes();
    let mut i = 0usize;
    let mut in_class = false;
    let mut unnamed_captures = 0usize;
    let mut named_captures = 0usize;
    let mut needs_fancy = false;

    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\\' {
            let Some(&next) = bytes.get(i + 1) else {
                break;
            };
            if !in_class {
                match next {
                    b'1'..=b'9' => {
                        return Err(CompileError::Unsupported("反向引用 \\1..\\9"));
                    }
                    b'k' => {
                        return Err(CompileError::Unsupported("命名反向引用 \\k<name>"));
                    }
                    b'Q' => {
                        return Err(CompileError::Unsupported("\\Q...\\E 字面引用"));
                    }
                    b'G' => {
                        return Err(CompileError::Unsupported("\\G 连续锚点"));
                    }
                    b'Z' => {
                        return Err(CompileError::Unsupported("\\Z 行尾锚点"));
                    }
                    _ => {}
                }
            }
            i += 2;
            continue;
        }

        if in_class {
            if c == b']' {
                in_class = false;
            }
            i += 1;
            continue;
        }

        if c == b'[' {
            in_class = true;
            i += 1;
            if bytes.get(i) == Some(&b'^') {
                i += 1;
            }
            // A leading ']' is a literal member of a .NET character class.
            if bytes.get(i) == Some(&b']') {
                i += 1;
            }
            continue;
        }

        if c == b'(' {
            if bytes.get(i + 1) != Some(&b'?') {
                unnamed_captures += 1;
                i += 1;
                continue;
            }
            let Some(&kind) = bytes.get(i + 2) else {
                i += 1;
                continue;
            };
            match kind {
                b'=' | b'!' => {
                    needs_fancy = true;
                }
                b'>' => {
                    return Err(CompileError::Unsupported("原子组 (?>...)"));
                }
                b'(' => {
                    return Err(CompileError::Unsupported("条件组 (?(...)...)"));
                }
                b'#' => {
                    return Err(CompileError::Unsupported("注释组 (?#...)"));
                }
                b'\'' => {
                    return Err(CompileError::Unsupported("(?'name'...) 命名组语法"));
                }
                b'P' => {
                    return Err(CompileError::Unsupported("(?P<name>...) Python 命名组语法"));
                }
                b'<' => match bytes.get(i + 3) {
                    Some(b'=') | Some(b'!') => {
                        needs_fancy = true;
                    }
                    Some(_) => {
                        let Some(rel_end) = bytes[i + 3..].iter().position(|&b| b == b'>') else {
                            // Let the backend report the unterminated group.
                            i += 1;
                            continue;
                        };
                        let name = &bytes[i + 3..i + 3 + rel_end];
                        if name.contains(&b'-') {
                            return Err(CompileError::Unsupported("平衡组 (?<name1-name2>...)"));
                        }
                        named_captures += 1;
                        i += 3 + rel_end + 1;
                        continue;
                    }
                    None => {
                        i += 1;
                        continue;
                    }
                },
                b':' => {}
                _ => {
                    // Inline flags: only the subset shared with .NET is accepted.
                    // 'n' (explicit capture), 'U', 'R', etc. must not silently
                    // acquire Rust-only semantics.
                    let mut j = i + 2;
                    while let Some(&flag) = bytes.get(j) {
                        if flag == b':' || flag == b')' {
                            break;
                        }
                        if !matches!(flag, b'i' | b'm' | b's' | b'x' | b'-') {
                            return Err(CompileError::Unsupported(
                                "内联选项（仅支持 i/m/s/x/- 子集）",
                            ));
                        }
                        j += 1;
                    }
                }
            }
        }
        i += 1;
    }

    if unnamed_captures > 0 && named_captures > 0 {
        return Err(CompileError::Unsupported(
            "混用命名与未命名捕获组（.NET 编号规则不同）",
        ));
    }
    Ok(needs_fancy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_shared_syntax_and_routes_lookaround_to_fancy_backend() {
        for ok in ["(?i)abc", "(?:a)(b)", "(?<x>a)", "(?i:a|b)", "[()\\]]+"] {
            assert!(matches!(compile(ok), Ok(CompiledRegex::Fast(_))), "{ok}");
        }
        for ok in ["(?=a)", "(?!a)", "(?<=a)", "(?<!a)", "(?=.*\\bW1\\b).*$"] {
            assert!(matches!(compile(ok), Ok(CompiledRegex::Fancy(_))), "{ok}");
        }
        for (bad, needle) in [
            ("(?>a)", "原子组"),
            ("(?(1)a|b)", "条件组"),
            ("(a)\\1", "反向引用"),
            ("(?<x>a)\\k<x>", "命名反向引用"),
            ("(?<x>a)(b)", "混用"),
            ("(?n)a", "内联选项"),
        ] {
            match compile(bad) {
                Err(CompileError::Unsupported(msg)) => {
                    assert!(msg.contains(needle), "{bad}: {msg}")
                }
                _ => panic!("{bad}: expected named unsupported error"),
            }
        }
    }

    #[test]
    fn lookaround_counts_and_replaces_like_dotnet() {
        let positive = compile("(?i)(?=.*\\bW1\\b).*$|(?=.*\\bW2\\b).*$").unwrap();
        assert_eq!(positive.count_matches("please W1 now"), Ok(1));
        assert_eq!(positive.count_matches("hello w2 world"), Ok(1));
        assert_eq!(positive.count_matches("nothing relevant here"), Ok(0));
        let look = compile("(?=a)").unwrap();
        let out = look.replace_all_with("aa", |_| "x".to_string()).unwrap();
        assert_eq!(out, "xaxa");
        let behind = compile("(?<=a)").unwrap();
        assert_eq!(
            behind.replace_all_with("aa", |_| "x".to_string()).unwrap(),
            "axax"
        );
        assert_eq!(compile("(?!z)").unwrap().count_matches("abc"), Ok(4)); // includes end position, matches .NET
    }
}
