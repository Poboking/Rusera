//! Single authoritative constant-expression evaluator for `#DIM` dimensions,
//! integer/string initializers and `@"..."` interpolation.
//!
//! The public `eval_dim_expr` / `eval_dim_value` wrappers keep their historical
//! `Option` shape. `try_eval_dim_*` expose the exact failure text retained from
//! the former runtime initializer folder. Kotlin anchors: `UserVariables.kt`
//! `evalDimExpr:819`, `resolveDimConstant:854`, numeric literals `:899-948`,
//! `ErbLexer` escapes and `LexicalAnalyzer.cs:1195-1290` formatted strings.

use std::fmt;

use crate::dim_fold::{DimFoldArg, DimParseConfig, DimValue, MACRO_HOPS};

const MAX_EXPR_NESTING: u32 = 128;
const MAX_STR_BYTES: usize = 16 * 1024 * 1024;
const MAX_STR_REPEAT: i64 = 10_000;

/// Detailed constant-folding failure. `Display` is the stable diagnostic text;
/// the historical `Option` APIs simply discard it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DimEvalError {
    message: String,
}

impl DimEvalError {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for DimEvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DimEvalError {}

/// Checked integer-channel fold; errors preserve the initializer folder's text.
pub fn try_eval_dim_expr(text: &str, config: &DimParseConfig) -> Result<i64, DimEvalError> {
    eval_int_internal(text, config, 0, 0).map_err(DimEvalError::new)
}

/// Checked typed fold: integers, string literals/functions and interpolation.
pub fn try_eval_dim_value(text: &str, config: &DimParseConfig) -> Result<DimValue, DimEvalError> {
    eval_value_internal(text, config, 0, 0).map_err(DimEvalError::new)
}

/// Checked string-initializer fold (mixed `+` coercion and `*` repetition).
pub fn try_eval_dim_string(text: &str, config: &DimParseConfig) -> Result<String, DimEvalError> {
    eval_string_internal(text, config, 0, 0).map_err(DimEvalError::new)
}

/// Historical `Option<i64>` API, now covering the full operator set.
pub fn eval_dim_expr(text: &str, config: &DimParseConfig) -> Option<i64> {
    try_eval_dim_expr(text, config).ok()
}

/// Historical typed `Option<DimValue>` API.
pub fn eval_dim_value(text: &str, config: &DimParseConfig) -> Option<DimValue> {
    try_eval_dim_value(text, config).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Plus,
    Minus,
    Mul,
    Div,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    BitNot,
    Not,
    Lt,
    Gt,
    Le,
    Ge,
    EqEq,
    Ne,
    Shl,
    Shr,
    And,
    Or,
    Xor,
    Nand,
    Nor,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ETok {
    Int(i64),
    Ident(String),
    Str(String),
    Interp(String),
    LParen,
    RParen,
    Comma,
    Op(Op),
    Eq,
}

fn lex(text: &str) -> Result<Vec<ETok>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '(' => {
                out.push(ETok::LParen);
                i += 1;
            }
            ')' => {
                out.push(ETok::RParen);
                i += 1;
            }
            ',' => {
                out.push(ETok::Comma);
                i += 1;
            }
            '=' if chars.get(i + 1) == Some(&'=') => {
                out.push(ETok::Op(Op::EqEq));
                i += 2;
            }
            '=' => {
                out.push(ETok::Eq);
                i += 1;
            }
            '"' | '\'' => {
                let (s, next) = read_string(&chars, i)?;
                out.push(ETok::Str(s));
                i = next;
            }
            '@' => {
                if chars.get(i + 1) == Some(&'"') {
                    let (raw, next) = read_interp_raw(&chars, i + 1)?;
                    out.push(ETok::Interp(raw));
                    i = next;
                } else {
                    return Err("unexpected character `@`".into());
                }
            }
            '+' => {
                out.push(ETok::Op(Op::Plus));
                i += 1;
            }
            '-' => {
                out.push(ETok::Op(Op::Minus));
                i += 1;
            }
            '*' => {
                out.push(ETok::Op(Op::Mul));
                i += 1;
            }
            '/' => {
                out.push(ETok::Op(Op::Div));
                i += 1;
            }
            '%' => {
                out.push(ETok::Op(Op::Mod));
                i += 1;
            }
            '~' => {
                out.push(ETok::Op(Op::BitNot));
                i += 1;
            }
            '&' if chars.get(i + 1) == Some(&'&') => {
                out.push(ETok::Op(Op::And));
                i += 2;
            }
            '&' => {
                out.push(ETok::Op(Op::BitAnd));
                i += 1;
            }
            '|' if chars.get(i + 1) == Some(&'|') => {
                out.push(ETok::Op(Op::Or));
                i += 2;
            }
            '|' => {
                out.push(ETok::Op(Op::BitOr));
                i += 1;
            }
            '^' if chars.get(i + 1) == Some(&'^') => {
                out.push(ETok::Op(Op::Xor));
                i += 2;
            }
            '^' => {
                out.push(ETok::Op(Op::BitXor));
                i += 1;
            }
            '!' if chars.get(i + 1) == Some(&'&') => {
                out.push(ETok::Op(Op::Nand));
                i += 2;
            }
            '!' if chars.get(i + 1) == Some(&'|') => {
                out.push(ETok::Op(Op::Nor));
                i += 2;
            }
            '!' if chars.get(i + 1) == Some(&'=') => {
                out.push(ETok::Op(Op::Ne));
                i += 2;
            }
            '!' => {
                out.push(ETok::Op(Op::Not));
                i += 1;
            }
            '<' if chars.get(i + 1) == Some(&'<') => {
                out.push(ETok::Op(Op::Shl));
                i += 2;
            }
            '<' if chars.get(i + 1) == Some(&'=') => {
                out.push(ETok::Op(Op::Le));
                i += 2;
            }
            '<' => {
                out.push(ETok::Op(Op::Lt));
                i += 1;
            }
            '>' if chars.get(i + 1) == Some(&'>') => {
                out.push(ETok::Op(Op::Shr));
                i += 2;
            }
            '>' if chars.get(i + 1) == Some(&'=') => {
                out.push(ETok::Op(Op::Ge));
                i += 2;
            }
            '>' => {
                out.push(ETok::Op(Op::Gt));
                i += 1;
            }
            _ if c.is_ascii_digit() => {
                let (v, next) = read_int(&chars, i)?;
                out.push(ETok::Int(v));
                i = next;
            }
            _ => {
                let start = i;
                while i < chars.len() {
                    let ch = chars[i];
                    if ch.is_whitespace()
                        || matches!(
                            ch,
                            '(' | ')' | ',' | '=' | '"' | '\'' | '+' | '-' | '*' | '/' | '%' | '&'
                                | '|' | '^' | '~' | '!' | '<' | '>' | '@' | ';'
                        )
                    {
                        break;
                    }
                    i += 1;
                }
                if i == start {
                    return Err(format!("unexpected character `{c}`"));
                }
                out.push(ETok::Ident(chars[start..i].iter().collect()));
            }
        }
    }
    Ok(out)
}

/// Normal string literal: supports both ERB doubled-quote escapes and the
/// backslash escapes used by runtime initializer fixtures.
fn read_string(chars: &[char], start: usize) -> Result<(String, usize), String> {
    let quote = chars[start];
    let mut i = start + 1;
    let mut s = String::new();
    while i < chars.len() {
        let c = chars[i];
        if c == quote {
            if chars.get(i + 1) == Some(&quote) {
                s.push(quote);
                i += 2;
                continue;
            }
            return Ok((s, i + 1));
        }
        if c == '\\' {
            let Some(&esc) = chars.get(i + 1) else {
                return Err("string escape truncated".into());
            };
            if esc == '\n' || esc == '\r' {
                i += 2;
                if esc == '\r' && chars.get(i) == Some(&'\n') {
                    i += 1;
                }
                continue;
            }
            match esc {
                'n' => s.push('\n'),
                't' => s.push('\t'),
                's' => s.push(' '),
                'S' => s.push('\u{3000}'),
                other => {
                    // Preserve historical SEQUENCEINPUT `\e` spelling for
                    // normal strings; formatted strings handle it separately.
                    if other == 'e' {
                        s.push('\\');
                    }
                    s.push(other);
                }
            }
            i += 2;
            continue;
        }
        s.push(c);
        i += 1;
    }
    Err("string literal not closed".into())
}

fn read_interp_raw(chars: &[char], quote: usize) -> Result<(String, usize), String> {
    let mut i = quote + 1;
    let mut raw = String::new();
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            return Ok((raw, i + 1));
        }
        if c == '\\' {
            let Some(&next) = chars.get(i + 1) else {
                return Err("string escape truncated".into());
            };
            raw.push(c);
            raw.push(next);
            i += 2;
            continue;
        }
        if c == '{' || c == '%' {
            // Embedded expressions may themselves contain quoted strings or
            // nested `@"..."` formatted strings. Keep the whole balanced
            // segment opaque to the outer quote scan. An unclosed segment
            // falls back to plain scanning so the evaluator reports the
            // historical `unclosed \`{\`/\`%\`` diagnostic.
            if let Some(end) = skip_embedded_raw(chars, i + 1, c, 1) {
                raw.extend(chars[i..=end].iter());
                i = end + 1;
                continue;
            }
        }
        raw.push(c);
        i += 1;
    }
    Err("string literal not closed".into())
}

fn skip_raw_quoted(chars: &[char], start: usize) -> usize {
    let quote = chars[start];
    let mut i = start + 1;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            i += 2;
            continue;
        }
        if c == quote {
            if chars.get(i + 1) == Some(&quote) {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    chars.len()
}

/// Skip one nested `@"..."` literal (including its own embedded segments).
/// Returns the index just after its closing quote, or `chars.len()` if unclosed.
fn skip_raw_formatted(chars: &[char], at: usize, depth: u32) -> usize {
    if depth >= MAX_EXPR_NESTING {
        return chars.len();
    }
    let mut i = at + 2;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            i += 2;
            continue;
        }
        if c == '"' {
            return i + 1;
        }
        if c == '{' || c == '%' {
            if let Some(end) = skip_embedded_raw(chars, i + 1, c, depth + 1) {
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    chars.len()
}

/// Find the closing `}`/`%` of an embedded expression, skipping quoted,
/// single-quoted and nested formatted strings. Returns its char index.
fn skip_embedded_raw(chars: &[char], start: usize, open: char, depth: u32) -> Option<usize> {
    if depth >= MAX_EXPR_NESTING {
        return None;
    }
    let mut i = start;
    let mut brace_depth = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '@' && chars.get(i + 1) == Some(&'"') {
            let next = skip_raw_formatted(chars, i, depth + 1);
            if next >= chars.len() {
                return None;
            }
            i = next;
            continue;
        }
        if c == '"' || c == '\'' {
            let next = skip_raw_quoted(chars, i);
            if next >= chars.len() {
                return None;
            }
            i = next;
            continue;
        }
        if open == '%' {
            if c == '%' {
                return Some(i);
            }
        } else if c == '{' {
            brace_depth += 1;
        } else if c == '}' {
            if brace_depth == 0 {
                return Some(i);
            }
            brace_depth -= 1;
        }
        i += 1;
    }
    None
}

/// Kotlin/ErbLexer numeric literal: decimal/0x/0b, `p` power-of-two and `e`
/// power-of-ten scaling. For both suffix kinds the exponent uses the mantissa
/// radix (`0x10p10 = 16 << 16`); hex/bin mantissas are read as 64-bit patterns.
fn read_int(chars: &[char], start: usize) -> Result<(i64, usize), String> {
    let mut i = start;
    let (radix, mant_start) = if chars.get(i) == Some(&'0')
        && matches!(chars.get(i + 1), Some('x') | Some('X'))
    {
        i += 2;
        (16u32, i)
    } else if chars.get(i) == Some(&'0')
        && matches!(chars.get(i + 1), Some('b') | Some('B'))
    {
        i += 2;
        (2u32, i)
    } else {
        (10u32, i)
    };
    while i < chars.len() && chars[i].is_digit(radix) {
        i += 1;
    }
    if i == mant_start {
        return Err("number literal has no digits".into());
    }
    let mant_text: String = chars[mant_start..i].iter().collect();
    let mant = if radix == 10 {
        i64::from_str_radix(&mant_text, radix)
    } else {
        u64::from_str_radix(&mant_text, radix).map(|v| v as i64)
    }
    .map_err(|_| format!("bad integer literal `{mant_text}`"))?;
    let mut value: i128 = mant as i128;
    if i < chars.len()
        && matches!(
            chars[i],
            'p' | 'P' | 'e' | 'E'
        )
    {
        let is_p = chars[i] == 'p' || chars[i] == 'P';
        i += 1;
        let exp_start = i;
        while i < chars.len() && chars[i].is_digit(radix) {
            i += 1;
        }
        if i == exp_start {
            return Err("exponent has no digits".into());
        }
        let exp_text: String = chars[exp_start..i].iter().collect();
        let exp = u32::from_str_radix(&exp_text, radix)
            .map_err(|_| format!("bad exponent `{exp_text}`"))?;
        if is_p {
            if exp >= i128::BITS {
                return Err("power exponent too large".into());
            }
            value = value
                .checked_shl(exp)
                .ok_or_else(|| "integer literal overflow".to_string())?;
        } else {
            let mut base: i128 = 1;
            for _ in 0..exp {
                base = base
                    .checked_mul(10)
                    .ok_or_else(|| "integer literal overflow".to_string())?;
            }
            value = value
                .checked_mul(base)
                .ok_or_else(|| "integer literal overflow".to_string())?;
        }
    }
    if i < chars.len() && matches!(chars[i], '.' | 'f' | 'F' | 'd' | 'D') {
        return Err("float literal in integer declaration".into());
    }
    if i < chars.len() && chars[i].is_ascii_alphanumeric() {
        return Err(format!(
            "invalid digit `{}` in integer literal",
            chars[i]
        ));
    }
    if value < i64::MIN as i128 || value > i64::MAX as i128 {
        return Err("integer literal out of i64 range".into());
    }
    Ok((value as i64, i))
}

fn is_expr_form(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '+' | '-' | '*' | '/' | '%' | '(' | ')' | '&' | '|' | '^' | '~' | '!' | '<' | '>' | '='))
}

fn unresolved_ident(name: &str) -> String {
    format!("unresolved constant `{name}`")
}

fn resolve_ident_int(
    config: &DimParseConfig,
    name: &str,
    macro_depth: u32,
    call_depth: u32,
) -> Result<i64, String> {
    let key = name.to_ascii_uppercase();
    if let Some(&value) = config.int_constants.get(&key) {
        return Ok(value);
    }
    let mut text = config.macros.get(&key).ok_or_else(|| unresolved_ident(name))?;
    let mut hops = 0u32;
    while hops < MACRO_HOPS {
        let t = text.trim();
        if t.is_empty() {
            return Err(unresolved_ident(name));
        }
        let upper = t.to_ascii_uppercase();
        if let Some(&value) = config.int_constants.get(&upper) {
            return Ok(value);
        }
        if is_expr_form(t) {
            if macro_depth >= MACRO_HOPS {
                return Err(unresolved_ident(name));
            }
            return eval_int_internal(t, config, macro_depth + 1, call_depth)
                .map_err(|_| unresolved_ident(name));
        }
        // Pure numeric macro body (including 0x/0b/p/e forms) or another
        // identifier. An identifier body is followed as a macro chain.
        if let Ok(value) = eval_int_internal(t, config, macro_depth + 1, call_depth) {
            return Ok(value);
        }
        let Some(next) = config.macros.get(&upper) else {
            return Err(unresolved_ident(name));
        };
        text = next;
        hops += 1;
    }
    Err(unresolved_ident(name))
}

fn concat_checked(mut lhs: String, rhs: &str) -> Result<String, String> {
    if lhs.len().saturating_add(rhs.len()) > MAX_STR_BYTES {
        return Err("string initializer exceeds constant string limit".into());
    }
    lhs.push_str(rhs);
    Ok(lhs)
}

fn repeat_const_str(text: &str, count: i64) -> Result<String, String> {
    if !(0..MAX_STR_REPEAT).contains(&count) {
        return Err(format!("string repetition count out of range: {count}"));
    }
    if text.is_empty() || count == 0 {
        return Ok(String::new());
    }
    let bytes = text
        .len()
        .checked_mul(count as usize)
        .filter(|&n| n <= MAX_STR_BYTES)
        .ok_or_else(|| "string repetition exceeds constant string limit".to_string())?;
    let mut out = String::with_capacity(bytes);
    for _ in 0..count {
        out.push_str(text);
    }
    Ok(out)
}

fn int_of(value: DimValue) -> Result<i64, String> {
    match value {
        DimValue::Int(v) => Ok(v),
        DimValue::Str(_) => Err("integer operand required in constant expression".into()),
    }
}

struct TypedParser<'a, 'c> {
    toks: &'a [ETok],
    pos: usize,
    cfg: &'c DimParseConfig,
    macro_depth: u32,
    call_depth: u32,
    nest: u32,
}

impl<'a, 'c> TypedParser<'a, 'c> {
    fn peek(&self) -> Option<&ETok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<ETok> {
        let tok = self.toks.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, op: Op) -> bool {
        if self.peek() == Some(&ETok::Op(op)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn enter(&mut self) -> Result<(), String> {
        if self.nest >= MAX_EXPR_NESTING {
            return Err("constant expression nesting limit exceeded".into());
        }
        self.nest += 1;
        Ok(())
    }

    fn leave(&mut self) {
        self.nest -= 1;
    }

    fn parse(&mut self) -> Result<DimValue, String> {
        let value = self.logical()?;
        if self.pos != self.toks.len() {
            return Err("trailing tokens in constant expression".into());
        }
        Ok(value)
    }

    fn logical(&mut self) -> Result<DimValue, String> {
        let mut lhs = self.bitwise()?;
        loop {
            if self.eat(Op::And) {
                let a = int_of(lhs)?;
                let b = int_of(self.bitwise()?)?;
                lhs = DimValue::Int(i64::from(a != 0 && b != 0));
            } else if self.eat(Op::Or) {
                let a = int_of(lhs)?;
                let b = int_of(self.bitwise()?)?;
                lhs = DimValue::Int(i64::from(a != 0 || b != 0));
            } else if self.eat(Op::Xor) {
                let a = int_of(lhs)?;
                let b = int_of(self.bitwise()?)?;
                lhs = DimValue::Int(i64::from((a != 0) ^ (b != 0)));
            } else if self.eat(Op::Nand) {
                let a = int_of(lhs)?;
                let b = int_of(self.bitwise()?)?;
                lhs = DimValue::Int(i64::from(!(a != 0 && b != 0)));
            } else if self.eat(Op::Nor) {
                let a = int_of(lhs)?;
                let b = int_of(self.bitwise()?)?;
                lhs = DimValue::Int(i64::from(!(a != 0 || b != 0)));
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn bitwise(&mut self) -> Result<DimValue, String> {
        let mut lhs = self.equality()?;
        loop {
            if self.eat(Op::BitAnd) {
                let value = int_of(lhs)? & int_of(self.equality()?)?;
                lhs = DimValue::Int(value);
            } else if self.eat(Op::BitOr) {
                let value = int_of(lhs)? | int_of(self.equality()?)?;
                lhs = DimValue::Int(value);
            } else if self.eat(Op::BitXor) {
                let value = int_of(lhs)? ^ int_of(self.equality()?)?;
                lhs = DimValue::Int(value);
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn equality(&mut self) -> Result<DimValue, String> {
        let mut lhs = self.relational()?;
        loop {
            if self.eat(Op::EqEq) {
                let a = int_of(lhs)?;
                let b = int_of(self.relational()?)?;
                lhs = DimValue::Int(i64::from(a == b));
            } else if self.eat(Op::Ne) {
                let a = int_of(lhs)?;
                let b = int_of(self.relational()?)?;
                lhs = DimValue::Int(i64::from(a != b));
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn relational(&mut self) -> Result<DimValue, String> {
        let mut lhs = self.shift()?;
        loop {
            let next = if self.eat(Op::Lt) {
                Some(Op::Lt)
            } else if self.eat(Op::Gt) {
                Some(Op::Gt)
            } else if self.eat(Op::Le) {
                Some(Op::Le)
            } else if self.eat(Op::Ge) {
                Some(Op::Ge)
            } else {
                None
            };
            let Some(op) = next else { break };
            let a = int_of(lhs)?;
            let b = int_of(self.shift()?)?;
            let value = match op {
                Op::Lt => a < b,
                Op::Gt => a > b,
                Op::Le => a <= b,
                Op::Ge => a >= b,
                _ => unreachable!(),
            };
            lhs = DimValue::Int(i64::from(value));
        }
        Ok(lhs)
    }

    fn shift(&mut self) -> Result<DimValue, String> {
        let mut lhs = self.expr()?;
        loop {
            if self.eat(Op::Shl) {
                let a = int_of(lhs)?;
                let b = int_of(self.expr()?)?;
                lhs = DimValue::Int(a.wrapping_shl((b as u64 & 63) as u32));
            } else if self.eat(Op::Shr) {
                let a = int_of(lhs)?;
                let b = int_of(self.expr()?)?;
                lhs = DimValue::Int(a.wrapping_shr((b as u64 & 63) as u32));
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn expr(&mut self) -> Result<DimValue, String> {
        let mut lhs = self.term()?;
        loop {
            if self.eat(Op::Plus) {
                let rhs = self.term()?;
                lhs = match (lhs, rhs) {
                    (DimValue::Int(a), DimValue::Int(b)) => DimValue::Int(
                        a.checked_add(b).ok_or_else(|| "constant overflow".to_string())?,
                    ),
                    (DimValue::Str(a), DimValue::Str(b)) => DimValue::Str(concat_checked(a, &b)?),
                    (DimValue::Str(a), DimValue::Int(b)) => {
                        DimValue::Str(concat_checked(a, &b.to_string())?)
                    }
                    (DimValue::Int(a), DimValue::Str(b)) => {
                        DimValue::Str(concat_checked(a.to_string(), &b)?)
                    }
                };
            } else if self.eat(Op::Minus) {
                let rhs = int_of(self.term()?)?;
                let value = int_of(lhs)?
                    .checked_sub(rhs)
                    .ok_or_else(|| "constant overflow".to_string())?;
                lhs = DimValue::Int(value);
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn term(&mut self) -> Result<DimValue, String> {
        let mut value = self.factor()?;
        loop {
            if self.eat(Op::Mul) {
                value = match (value, self.factor()?) {
                    (DimValue::Int(a), DimValue::Int(b)) => DimValue::Int(
                        a.checked_mul(b).ok_or_else(|| "constant overflow".to_string())?,
                    ),
                    (DimValue::Str(s), DimValue::Int(n))
                    | (DimValue::Int(n), DimValue::Str(s)) => {
                        DimValue::Str(repeat_const_str(&s, n)?)
                    }
                    (DimValue::Str(_), DimValue::Str(_)) => {
                        return Err("cannot multiply two strings".into())
                    }
                };
            } else if self.eat(Op::Div) {
                let lhs = int_of(value)?;
                let rhs = int_of(self.factor()?)?;
                if rhs == 0 {
                    return Err("division by zero in constant expression".into());
                }
                value = DimValue::Int(
                    lhs.checked_div(rhs)
                        .ok_or_else(|| "constant overflow".to_string())?,
                );
            } else if self.eat(Op::Mod) {
                let lhs = int_of(value)?;
                let rhs = int_of(self.factor()?)?;
                if rhs == 0 {
                    return Err("modulo by zero in constant expression".into());
                }
                value = DimValue::Int(
                    lhs.checked_rem(rhs)
                        .ok_or_else(|| "constant overflow".to_string())?,
                );
            } else {
                break;
            }
        }
        Ok(value)
    }

    fn factor(&mut self) -> Result<DimValue, String> {
        self.enter()?;
        let value = self.factor_inner();
        self.leave();
        value
    }

    fn factor_inner(&mut self) -> Result<DimValue, String> {
        match self.peek() {
            Some(ETok::Op(Op::Plus)) => {
                self.pos += 1;
                self.factor()
            }
            Some(ETok::Op(Op::Minus)) => {
                self.pos += 1;
                let v = int_of(self.factor()?)?;
                v.checked_neg()
                    .map(DimValue::Int)
                    .ok_or_else(|| "constant overflow".to_string())
            }
            Some(ETok::Op(Op::BitNot)) => {
                self.pos += 1;
                Ok(DimValue::Int(!int_of(self.factor()?)?))
            }
            Some(ETok::Op(Op::Not)) => {
                self.pos += 1;
                Ok(DimValue::Int(i64::from(int_of(self.factor()?)? == 0)))
            }
            _ => self.primary(),
        }
    }

    fn primary(&mut self) -> Result<DimValue, String> {
        let Some(tok) = self.next() else {
            return Err("unexpected end of constant expression".into());
        };
        match tok {
            ETok::Int(v) => Ok(DimValue::Int(v)),
            ETok::Str(s) => Ok(DimValue::Str(s)),
            ETok::Interp(raw) => {
                eval_interp(&raw, self.cfg, self.macro_depth, self.call_depth + 1).map(DimValue::Str)
            }
            ETok::Ident(name) => self.ident_or_call(name),
            ETok::LParen => {
                self.enter()?;
                let value = self.logical();
                let value = match value {
                    Ok(v) => {
                        if matches!(self.next(), Some(ETok::RParen)) {
                            Ok(v)
                        } else {
                            Err("missing `)`".into())
                        }
                    }
                    Err(e) => Err(e),
                };
                self.leave();
                value
            }
            other => Err(format!("unexpected token {other:?} in constant expression")),
        }
    }

    fn ident_or_call(&mut self, name: String) -> Result<DimValue, String> {
        if matches!(self.peek(), Some(ETok::LParen)) {
            return self.call_function(name);
        }
        resolve_ident_int(self.cfg, &name, self.macro_depth, self.call_depth)
            .map(DimValue::Int)
            .or_else(|e| {
                self.cfg
                    .str_constants
                    .get(&name.to_ascii_uppercase())
                    .cloned()
                    .map(DimValue::Str)
                    .ok_or(e)
            })
    }

    fn call_function(&mut self, name: String) -> Result<DimValue, String> {
        if !matches!(self.peek(), Some(ETok::LParen)) {
            return Err(unresolved_ident(&name));
        }
        self.enter()?;
        self.pos += 1;
        let result = self.call_function_inner(name);
        self.leave();
        result
    }

    fn call_function_inner(&mut self, name: String) -> Result<DimValue, String> {
        let args = self.parse_args()?;
        if !matches!(self.next(), Some(ETok::RParen)) {
            return Err("missing `)`".into());
        }
        let folder = self
            .cfg
            .function_folder
            .as_ref()
            .ok_or_else(|| unresolved_ident(&name))?;
        let upper = name.to_ascii_uppercase();
        if let Some(value) = folder.fold_int(&upper, &args) {
            return Ok(DimValue::Int(value));
        }
        folder
            .fold_str(&upper, &args)
            .map(DimValue::Str)
            .ok_or_else(|| unresolved_ident(&name))
    }

    fn parse_args(&mut self) -> Result<Vec<DimFoldArg>, String> {
        let mut args = Vec::new();
        if matches!(self.peek(), Some(ETok::RParen)) {
            return Ok(args);
        }
        loop {
            args.push(self.parse_arg()?);
            match self.peek() {
                Some(ETok::Comma) => self.pos += 1,
                Some(ETok::RParen) => break,
                _ => return Err("trailing tokens in constant expression".into()),
            }
        }
        Ok(args)
    }

    fn parse_arg(&mut self) -> Result<DimFoldArg, String> {
        let start = self.pos;
        if let Ok(value) = self.logical() {
            if matches!(self.peek(), Some(ETok::Comma | ETok::RParen)) {
                return Ok(match value {
                    DimValue::Int(v) => DimFoldArg::Int(v),
                    DimValue::Str(s) => DimFoldArg::Str(s),
                });
            }
        }
        self.pos = start;
        if let Some(ETok::Ident(name)) = self.peek().cloned() {
            self.pos += 1;
            if let Ok(value) =
                resolve_ident_int(self.cfg, &name, self.macro_depth, self.call_depth)
            {
                return Ok(DimFoldArg::Int(value));
            }
            return Ok(DimFoldArg::Ident(name));
        }
        Err("unexpected end of constant expression".into())
    }
}

fn eval_int_internal(
    text: &str,
    config: &DimParseConfig,
    macro_depth: u32,
    call_depth: u32,
) -> Result<i64, String> {
    if call_depth >= MAX_EXPR_NESTING {
        return Err("constant expression nesting limit exceeded".into());
    }
    let toks = lex(text)?;
    if toks.is_empty() {
        return Err("empty constant expression".into());
    }
    let mut parser = TypedParser {
        toks: &toks,
        pos: 0,
        cfg: config,
        macro_depth,
        call_depth,
        nest: 0,
    };
    int_of(parser.parse()?)
}

fn eval_value_internal(
    text: &str,
    config: &DimParseConfig,
    macro_depth: u32,
    call_depth: u32,
) -> Result<DimValue, String> {
    if call_depth >= MAX_EXPR_NESTING {
        return Err("constant expression nesting limit exceeded".into());
    }
    let toks = lex(text)?;
    if toks.is_empty() {
        return Err("empty constant expression".into());
    }
    let mut parser = TypedParser {
        toks: &toks,
        pos: 0,
        cfg: config,
        macro_depth,
        call_depth,
        nest: 0,
    };
    parser.parse()
}

/// String-initializer parser: `+` concatenates already-evaluated terms and may
/// coerce Int terms to decimal text; `*` binds tighter (repeat/multiply).
struct StrInitParser<'a, 'c> {
    toks: &'a [ETok],
    pos: usize,
    cfg: &'c DimParseConfig,
    macro_depth: u32,
    call_depth: u32,
    nest: u32,
}

impl<'a, 'c> StrInitParser<'a, 'c> {
    fn peek(&self) -> Option<&ETok> {
        self.toks.get(self.pos)
    }

    fn enter(&mut self) -> Result<(), String> {
        if self.nest >= MAX_EXPR_NESTING {
            return Err("constant expression nesting limit exceeded".into());
        }
        self.nest += 1;
        Ok(())
    }

    fn leave(&mut self) {
        self.nest -= 1;
    }

    fn concat(&mut self) -> Result<String, String> {
        let mut out = self.term()?.into_string();
        while matches!(self.peek(), Some(ETok::Op(Op::Plus))) {
            self.pos += 1;
            let rhs = self.term()?.into_string();
            out = concat_checked(out, &rhs)?;
        }
        Ok(out)
    }

    fn term(&mut self) -> Result<StrTerm, String> {
        let mut value = self.atom()?;
        while matches!(self.peek(), Some(ETok::Op(Op::Mul))) {
            self.pos += 1;
            let rhs = self.atom()?;
            value = match (value, rhs) {
                (StrTerm::Int(a), StrTerm::Int(b)) => StrTerm::Int(
                    a.checked_mul(b).ok_or_else(|| "constant overflow".to_string())?,
                ),
                (StrTerm::Str(s), StrTerm::Int(n))
                | (StrTerm::Int(n), StrTerm::Str(s)) => StrTerm::Str(repeat_const_str(&s, n)?),
                (StrTerm::Str(_), StrTerm::Str(_)) => {
                    return Err("cannot multiply two strings".into())
                }
            };
        }
        Ok(value)
    }

    fn atom(&mut self) -> Result<StrTerm, String> {
        self.enter()?;
        let result = self.atom_inner();
        self.leave();
        result
    }

    fn atom_inner(&mut self) -> Result<StrTerm, String> {
        let tok = self
            .peek()
            .cloned()
            .ok_or_else(|| "unexpected end of string initializer expression".to_string())?;
        self.pos += 1;
        match tok {
            ETok::Str(s) => Ok(StrTerm::Str(s)),
            ETok::Interp(raw) => eval_interp(&raw, self.cfg, self.macro_depth, self.call_depth + 1)
                .map(StrTerm::Str),
            ETok::Int(v) => Ok(StrTerm::Int(v)),
            ETok::Ident(name) => {
                if matches!(self.peek(), Some(ETok::LParen)) {
                    let mut typed = TypedParser {
                        toks: self.toks,
                        pos: self.pos,
                        cfg: self.cfg,
                        macro_depth: self.macro_depth,
                        call_depth: self.call_depth,
                        nest: self.nest,
                    };
                    let value = typed.call_function(name.clone())?;
                    self.pos = typed.pos;
                    return Ok(match value {
                        DimValue::Int(v) => StrTerm::Int(v),
                        DimValue::Str(s) => StrTerm::Str(s),
                    });
                }
                let key = name.to_ascii_uppercase();
                if let Some(s) = self.cfg.str_constants.get(&key) {
                    return Ok(StrTerm::Str(s.clone()));
                }
                if let Ok(v) =
                    resolve_ident_int(self.cfg, &name, self.macro_depth, self.call_depth)
                {
                    return Ok(StrTerm::Int(v));
                }
                Err(format!(
                    "unresolved constant `{name}` in string initializer"
                ))
            }
            ETok::LParen => {
                let s = self.concat()?;
                if !matches!(self.peek(), Some(ETok::RParen)) {
                    return Err("missing `)` in string initializer expression".into());
                }
                self.pos += 1;
                Ok(StrTerm::Str(s))
            }
            other => Err(format!(
                "unexpected token {other:?} in string initializer expression"
            )),
        }
    }
}

#[derive(Clone, Debug)]
enum StrTerm {
    Int(i64),
    Str(String),
}

impl StrTerm {
    fn into_string(self) -> String {
        match self {
            Self::Int(v) => v.to_string(),
            Self::Str(s) => s,
        }
    }
}

fn eval_string_internal(
    text: &str,
    config: &DimParseConfig,
    macro_depth: u32,
    call_depth: u32,
) -> Result<String, String> {
    if call_depth >= MAX_EXPR_NESTING {
        return Err("constant expression nesting limit exceeded".into());
    }
    let toks = lex(text)?;
    if toks.is_empty() {
        return Err("empty string initializer expression".into());
    }
    let mut parser = StrInitParser {
        toks: &toks,
        pos: 0,
        cfg: config,
        macro_depth,
        call_depth,
        nest: 0,
    };
    let out = parser.concat()?;
    if parser.pos != toks.len() {
        return Err("trailing tokens in string initializer expression".into());
    }
    Ok(out)
}

fn eval_interp(
    raw: &str,
    config: &DimParseConfig,
    macro_depth: u32,
    call_depth: u32,
) -> Result<String, String> {
    if call_depth >= MAX_EXPR_NESTING {
        return Err("constant expression nesting limit exceeded".into());
    }
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            let Some(&esc) = chars.get(i + 1) else {
                return Err("string escape truncated".into());
            };
            i += 2;
            if esc == '\r' && chars.get(i) == Some(&'\n') {
                i += 1;
                continue;
            }
            match esc {
                '\n' | '\r' => continue,
                's' => out.push(' '),
                'S' => out.push('\u{3000}'),
                't' => out.push('\t'),
                'n' => out.push('\n'),
                other => out.push(other),
            }
            continue;
        }
        if c == '{' || c == '%' {
            let Some(end) = find_interp_end(&chars, i + 1, c) else {
                return Err(format!("unclosed `{c}` in interpolated string"));
            };
            let inner: String = chars[i + 1..end].iter().collect();
            let value = eval_embedded_expr(inner.trim(), config, macro_depth, call_depth + 1)?;
            if out.len().saturating_add(value.len()) > MAX_STR_BYTES {
                return Err("interpolated string exceeds constant string limit".into());
            }
            out.push_str(&value);
            i = end + 1;
        } else {
            out.push(c);
            i += 1;
        }
    }
    Ok(out)
}

fn find_interp_end(chars: &[char], start: usize, open: char) -> Option<usize> {
    skip_embedded_raw(chars, start, open, 0)
}

fn eval_embedded_expr(
    inner: &str,
    config: &DimParseConfig,
    macro_depth: u32,
    call_depth: u32,
) -> Result<String, String> {
    match eval_int_internal(inner, config, macro_depth, call_depth) {
        Ok(v) => Ok(v.to_string()),
        Err(_) => eval_string_internal(inner, config, macro_depth, call_depth),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dim_fold::DimFunctionFolder;

    struct AddFolder;
    impl DimFunctionFolder for AddFolder {
        fn fold_int(&self, name: &str, args: &[DimFoldArg]) -> Option<i64> {
            match (name, args) {
                ("ADD", [DimFoldArg::Int(a), DimFoldArg::Int(b)]) => Some(a + b),
                ("GETLINESTR", [DimFoldArg::Str(s)]) => Some(s.len() as i64),
                _ => None,
            }
        }
        fn fold_str(&self, name: &str, args: &[DimFoldArg]) -> Option<String> {
            match (name, args) {
                ("UNICODE", [DimFoldArg::Int(65)]) => Some("A".into()),
                _ => None,
            }
        }
    }

    #[test]
    fn extended_numeric_literals_follow_kotlin_erb_lexer() {
        let cfg = DimParseConfig::new();
        for (text, expected) in [
            ("123", 123),
            ("0x1F", 31),
            ("0b1011", 11),
            ("1p0", 1),
            ("1p4", 16),
            // Hex mantissa => p exponent digits are hexadecimal.
            ("0x10p10", 16 * 65536),
            ("0x1p10", 65536),
            ("0x1Fp2", 124),
            ("0b101p10", 20),
            // Exponent digits follow the mantissa radix for `e` too.
            ("0b10e10", 200),
            ("1e3", 1000),
            ("0xFFFFFFFFFFFFFFFF", -1),
            ("0x8000000000000000", i64::MIN),
        ] {
            assert_eq!(try_eval_dim_expr(text, &cfg).unwrap(), expected, "{text}");
        }
        // 'e' is a hex mantissa digit when the mantissa radix is 16.
        assert_eq!(try_eval_dim_expr("0x10e2", &cfg).unwrap(), 0x10e2);
        for (text, error) in [
            ("0b102", "invalid digit `2` in integer literal"),
            ("0x", "number literal has no digits"),
            ("1p", "exponent has no digits"),
            ("1p200", "power exponent too large"),
            ("1e999", "integer literal overflow"),
            ("1.5", "float literal in integer declaration"),
            ("0x10000000000000000", "bad integer literal `10000000000000000`"),
        ] {
            assert_eq!(
                try_eval_dim_expr(text, &cfg).unwrap_err().message(),
                error,
                "{text}"
            );
        }
    }

    #[test]
    fn bit_shift_logical_precedence_matches_runtime_regressions() {
        let cfg = DimParseConfig::new();
        for (text, expected) in [
            ("1 & 3 + 1", 0),
            ("4 & 3 + 1", 4),
            ("2 + 1 << 2", 12),
            ("1 | 2 & 4", 0),
            ("1 < 2", 1),
            ("1 <= 1", 1),
            ("1 != 2", 1),
            ("!0", 1),
            ("!5", 0),
            ("~0", -1),
            ("1 == 1 && 0 != 1", 1),
            ("1 && 0 || 1", 1),
            ("1 ^^ 1", 0),
            ("1 ^^ 0", 1),
            ("0 !& 1", 1),
            ("0 !| 0", 1),
            ("1 << 64", 1),
            ("8 >> 64", 8),
            ("1 << 63", i64::MIN),
            ("-16 >> 2", -4),
            ("-1 >> 1", -1),
            ("1 + 2 == 3 && 4 >= 4", 1),
        ] {
            assert_eq!(eval_dim_expr(text, &cfg), Some(expected), "{text}");
        }
        assert_eq!(
            try_eval_dim_expr("9223372036854775807 + 1", &cfg)
                .unwrap_err()
                .message(),
            "constant overflow"
        );
        assert_eq!(
            try_eval_dim_expr("1 / 0", &cfg).unwrap_err().message(),
            "division by zero in constant expression"
        );
        assert_eq!(
            try_eval_dim_expr("1 % 0", &cfg).unwrap_err().message(),
            "modulo by zero in constant expression"
        );
        assert_eq!(
            try_eval_dim_expr("UNKNOWN + 1", &cfg).unwrap_err().message(),
            "unresolved constant `UNKNOWN`"
        );
        assert_eq!(
            try_eval_dim_expr("1 2", &cfg).unwrap_err().message(),
            "trailing tokens in constant expression"
        );
    }

    #[test]
    fn macros_and_folders_compose_with_extended_operators() {
        let cfg = DimParseConfig::new()
            .with_int_const("BASE", 5)
            .with_str_const("HEAD", "H")
            .with_macro("MASK", "BASE | 0x30")
            .with_macro("SHIFTED", "MASK >> 2")
            .with_macro("HEX", "0x10p10")
            .with_macro("CHAIN", "HEX")
            .with_folder(Box::new(AddFolder));
        assert_eq!(eval_dim_expr("MASK", &cfg), Some(0x35));
        assert_eq!(eval_dim_expr("SHIFTED + 1", &cfg), Some(14));
        assert_eq!(eval_dim_expr("CHAIN + 1e2", &cfg), Some(1_048_676));
        assert_eq!(eval_dim_expr("ADD(1 << 3, 4 & 3)", &cfg), Some(8));
        assert_eq!(eval_dim_expr("GETLINESTR(\"ab\" + \"c\") << 1", &cfg), Some(6));
        assert_eq!(
            eval_dim_value("UNICODE(65) + \"-\" + CHAIN", &cfg),
            Some(DimValue::Str("A-1048576".into()))
        );
        assert_eq!(
            try_eval_dim_expr("NOPE(1)", &cfg).unwrap_err().message(),
            "unresolved constant `NOPE`"
        );
    }

    #[test]
    fn strings_escapes_repetition_and_checked_messages() {
        let cfg = DimParseConfig::new()
            .with_int_const("N", 7)
            .with_str_const("HEAD", "[H]")
            .with_str_const("XY", "XY")
            .with_folder(Box::new(AddFolder));
        assert_eq!(eval_dim_value("\"a\"\"b\"", &cfg), Some(DimValue::Str("a\"b".into())));
        assert_eq!(
            try_eval_dim_string("\"a\\Sb\"", &cfg).unwrap(),
            "a\u{3000}b"
        );
        assert_eq!(try_eval_dim_string("\"a\\eb\"", &cfg).unwrap(), "a\\eb");
        assert_eq!(try_eval_dim_string("\"a\\rb\"", &cfg).unwrap(), "arb");
        assert_eq!(eval_dim_value("\"-\" * 3 + \"!\"", &cfg), Some(DimValue::Str("---!".into())));
        assert_eq!(try_eval_dim_string("2 * \"ab\"", &cfg).unwrap(), "abab");
        assert_eq!(try_eval_dim_string("HEAD + \"|\" + 42", &cfg).unwrap(), "[H]|42");
        assert_eq!(try_eval_dim_string("1 + 2", &cfg).unwrap(), "12");
        assert_eq!(try_eval_dim_string("\"x\" * N", &cfg).unwrap(), "xxxxxxx");
        assert_eq!(
            try_eval_dim_string("\"a\" * 10000", &cfg).unwrap_err().message(),
            "string repetition count out of range: 10000"
        );
        assert_eq!(
            try_eval_dim_expr("\"abc", &cfg).unwrap_err().message(),
            "string literal not closed"
        );
        assert_eq!(
            try_eval_dim_expr("\"a\\", &cfg).unwrap_err().message(),
            "string escape truncated"
        );
        assert_eq!(
            try_eval_dim_string("UNKNOWN_STR_CONST", &cfg)
                .unwrap_err()
                .message(),
            "unresolved constant `UNKNOWN_STR_CONST` in string initializer"
        );
    }

    #[test]
    fn interpolated_strings_cover_escapes_nested_forms_and_errors() {
        let cfg = DimParseConfig::new()
            .with_int_const("N", 7)
            .with_str_const("STR", "XY")
            .with_folder(Box::new(AddFolder));
        for (text, expected) in [
            ("@\"a%1+1%b{2+2}\"", "a2b4"),
            ("@\"v{N}\"", "v7"),
            ("@\"a\\%b\"", "a%b"),
            ("@\"a\\Sb\"", "a\u{3000}b"),
            ("@\"a\\eb\"", "aeb"),
            ("@\"a%STR%b\"", "aXYb"),
            ("@\"{1+2}-{@\"{4+5}\"}\"", "3-9"),
            ("@\"{ \"A\" + \"B\" }\"", "AB"),
            ("@\"v{UNICODE(65)}\"", "vA"),
            ("@\"s{ \"x\" * 3 }\"", "sxxx"),
            ("@\"e{0x10p2}\"", "e64"),
            ("@\"{1 % 100}\"", "1"),
        ] {
            assert_eq!(
                try_eval_dim_value(text, &cfg).unwrap(),
                DimValue::Str(expected.into()),
                "{text}"
            );
            assert_eq!(try_eval_dim_string(text, &cfg).unwrap(), expected, "{text}");
        }
        for (text, needle) in [
            ("@\"a%1+1\"", "unclosed `%` in interpolated string"),
            ("@\"a{1+2\"", "unclosed `{` in interpolated string"),
            ("@\"v{NOPE}\"", "unresolved constant `NOPE`"),
            ("@\"v{1/0}\"", "trailing tokens in string initializer expression"),
        ] {
            let err = try_eval_dim_string(text, &cfg).unwrap_err();
            assert!(err.message().contains(needle), "{text}: {err}");
            assert!(try_eval_dim_value(text, &cfg).is_err(), "{text}");
        }
    }
}
