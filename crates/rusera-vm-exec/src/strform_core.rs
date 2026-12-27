//! [W26-L2] STRFORM —— 运行期表单串展开。
//!
//! 语义锚（蛇版 4.981，Kotlin 只读参照）：
//! - `core-vm/.../fn/PureMethods.kt:1811-1835`（STRFORM：`ErbLexer.analyseFormattedString`
//!   + `FormStringTerm.fromLexerStrForm(...).getStrValue`；内层 CodeEE/LexError 包成
//!   `STRFORM函数: 字符串"…"展开错误: …`，其余异常包「展开时发生错误」）。
//! - 三种内嵌记号与 PRINTFORM 同一套转换原语：`expr/FormStringTerm.kt:107-119`（Curly）、
//!   `:126-134`（Percent）、`:136-138`（YenAt 选支）、`:192-244`（`{}`/`%` 内
//!   `expr[,width[,LEFT|RIGHT]]` 解析，LEFT→PadRight，缺省/RIGHT→PadLeft）。
//!
//! 实现口径：字符级扫描三种记号，内层表达式复用 `getvar.rs` 的运行期
//! lex/Parser/`eval_ast`（变量 / 函数调用 / 运算 / 三元），宽度与对齐交
//! `form_render::render_conv_i64_with_strlen`；`\@cond?真:假\@` 只求值选中支（惰性）。
//!
//! 已对拍 Kotlin 词法（`lexer/LexicalAnalyzer.kt:773-863` `analyseFormattedString`）：
//! 本实现字符级扫描覆盖 `{}` / `%` / `\@` 三记号，内层复用 `getvar.rs` 运行期
//! lex/Parser/`eval_ast`，宽度交 `form_render`；未闭合 `{`/`%` 与 Kotlin 同形报错
//! （`:793-794`、`:804-805`）。
//!
//! 已知子集边界（非待验证 TODO，新增形态时按锚补齐）：
//! - 三连记号 `***`/`+++`/`===`/`///`/`$$$` → 对应角色 NAME/CALLNAME 系统串变量
//!   （C# `LexicalAnalyzer.cs:1133-1147`、`StrForm.cs:216-238`）；
//! - `{}` 主表达式只收数值（Int/Real）、`%…%` 只收字符串（C# `StrForm.cs:310-335`，
//!   4.981放行Float）；本实现在 STRFORM 运行期求值后立即按同一类型闸拒错；
//! - 反斜杠转义 `\S`(全角空格)/`\n`/`\s`/`\t`/未知转义原样字符/续行消去/尾部孤立反斜杠报错
//!   （C# `LexicalAnalyzer.cs:1148-1201`）；`\%`/`\{` 等转义后只作字面量，不启转换；
//! - `\@cond?真#假\@` 以 `#` 为权威分隔符（C# `LexicalAnalyzer.cs:1231-1258`）；
//!   历史移植的 `:` 写法继续兼容。
//! 前序轮次在 261116 语料全量 grep 未见 STRFORM 调用（休眠内建；本机共享根 ERB 为空壳，
//! r16 未复跑语料 grep），罕见形态待真机/语料取证后再补。

use rusera_vm_types::{ErbError, ErbStr, Value};

use crate::form_render::{render_conv_i64_with_strlen, strlen_cp932};
use crate::vm::KernelExec;

/// 嵌套 YenAt 分支的最大深度（防止病态递归耗尽栈）。
const MAX_FORM_NESTING_DEPTH: u32 = 32;

impl<S: crate::source::FlatStmtSource> KernelExec<S> {
    /// STRFORM 入口（Kotlin PureMethods.kt:1811）。
    pub(crate) fn eval_strform_call(
        &mut self,
        call_idx: u32,
        depth: &mut u32,
    ) -> Result<Value, ErbError> {
        let format = self.eval_str_arg(call_idx, 0, "STRFORM", depth)?;
        let mut out: Vec<u16> = Vec::new();
        match self.expand_strform(&format, &mut out, 0) {
            Ok(()) => Ok(Value::Str(ErbStr::from_units(&out))),
            Err(e) => Err(self.code_error(&format!(
                "STRFORM函数: 字符串\"{format}\"展开错误: {}",
                e.display_text()
            ))),
        }
    }

    fn expand_strform(
        &mut self,
        s: &str,
        out: &mut Vec<u16>,
        depth: u32,
    ) -> Result<(), ErbError> {
        if depth > MAX_FORM_NESTING_DEPTH {
            return Err(self.code_error(&format!(
                "STRFORM: 表单嵌套超过 {MAX_FORM_NESTING_DEPTH} 层"
            )));
        }
        let chars: Vec<char> = s.chars().collect();
        self.expand_chars(&chars, out, depth)
    }

    fn expand_chars(
        &mut self,
        chars: &[char],
        out: &mut Vec<u16>,
        depth: u32,
    ) -> Result<(), ErbError> {
        let n = chars.len();
        let mut i = 0usize;
        while i < n {
            let c = chars[i];
            // `{expr[,w,L/R]}` Curly 转换（FormStringTerm.kt:107-119,192-238）。
            if c == '{' {
                let Some(j) = find_conversion_end(chars, i + 1, true, '}') else {
                    // 未闭合 `{`：Kotlin 词法在 analyseFormattedString 抛 LexError
                    // （LexicalAnalyzer.kt:804-805），STRFORM 经 PureMethods.kt:1825-1828
                    // 包成 CodeEE；忠实报错而非把 `{` 当字面量透传。
                    return Err(self.code_error("STRFORM: '{' 缺少对应的 '}'"));
                };
                let inner: String = chars[i + 1..j].iter().collect();
                self.render_conversion(&inner, out, true)?;
                i = j + 1;
                continue;
            }
            // `%expr[,w,L/R]%` Percent 转换（FormStringTerm.kt:126-134,243）。
            if c == '%' {
                let Some(j) = find_conversion_end(chars, i + 1, false, '%') else {
                    // 未闭合 `%` 与 `{` 同形：Kotlin LexicalAnalyzer.kt:793-794 抛 LexError。
                    return Err(self.code_error("STRFORM: '%' 缺少对应的 '%'"));
                };
                let inner: String = chars[i + 1..j].iter().collect();
                self.render_conversion(&inner, out, false)?;
                i = j + 1;
                continue;
            }
            // `\@cond?真:假\@` YenAt 条件选支（FormStringTerm.kt:136-138,181-183）。
            if c == '\\' && i + 1 < n && chars[i + 1] == '@' {
                let mut j = i + 2;
                let mut found = false;
                while j + 1 < n {
                    if chars[j] == '\\' && chars[j + 1] == '@' {
                        found = true;
                        break;
                    }
                    j += 1;
                }
                if !found {
                    push_utf16(out, '\\');
                    i += 1;
                    continue;
                }
                let inner: Vec<char> = chars[i + 2..j].to_vec();
                if let Some((q, colon)) = yen_separators(&inner) {
                    let cond: String = inner[..q].iter().collect();
                    let true_branch: String = inner[q + 1..colon].iter().collect();
                    let false_branch: String = if colon < inner.len() {
                        inner[colon + 1..].iter().collect()
                    } else {
                        String::new() // 缺 `:` → 假支空串（KT:181-183）
                    };
                    let cond_value = self.eval_runtime_expr(&cond)?;
                    let picked = if truthy(&cond_value) {
                        &true_branch
                    } else {
                        &false_branch
                    };
                    // 惰性：只求值选中支（KT:136-138 同口径）。
                    self.expand_strform(picked, out, depth + 1)?;
                } else {
                    push_utf16(out, '\\');
                    push_utf16(out, '@');
                }
                i = j + 2;
                continue;
            }
            // 三连记号：`$`/`*`/`+`/`/`/`=` 连续三个相同字符时，等价于
            // `%NAME:TARGET(0)%` 等无宽度字符串转换（C# LexicalAnalyzer.cs:1133-1147、
            // StrForm.cs:216-238；Kotlin FormStringTerm.kt:247-263）。
            if matches!(c, '$' | '*' | '+' | '/' | '=') && i + 2 < n && chars[i + 1] == c && chars[i + 2] == c {
                self.expand_triple_symbol(c, out)?;
                i += 3;
                continue;
            }
            // 反斜杠转义（C# LexicalAnalyzer.cs:1148-1201；KT:820-848）：
            // `\S`=全角空格、`\n`=换行、`\s`=半角空格、`\t`=TAB；`\`+换行=续行消去；
            // 其余 `\x` 原样输出 x（因此 `\{`/`\%`/`\$` 等可作字面量）。
            // 尾部孤立反斜杠是词法错误，不静默吞掉。
            if c == '\\' {
                let Some(&escaped) = chars.get(i + 1) else {
                    return Err(self.code_error("STRFORM: 转义符 '\\' 后缺少字符"));
                };
                match escaped {
                    '\n' => {}
                    'S' => push_utf16(out, '\u{3000}'),
                    'n' => push_utf16(out, '\n'),
                    's' => push_utf16(out, ' '),
                    't' => push_utf16(out, '\t'),
                    other => push_utf16(out, other),
                }
                i += 2;
                continue;
            }
            push_utf16(out, c);
            i += 1;
        }
        Ok(())
    }

    /// 三连记号 → 无宽度 Percent 转换的 NAME/CALLNAME 系统字符串变量。
    fn expand_triple_symbol(
        &mut self,
        code: char,
        out: &mut Vec<u16>,
    ) -> Result<(), ErbError> {
        let (role, variable) = match code {
            '*' => ("TARGET", "NAME"),
            '+' => ("MASTER", "CALLNAME"),
            '=' => ("PLAYER", "CALLNAME"),
            '/' => ("ASSI", "NAME"),
            '$' => ("TARGET", "CALLNAME"),
            _ => return Err(self.code_error(&format!("STRFORM: 不正な三連記号 '{code}'"))),
        };
        let role_id = match self.eval_runtime_expr(role)? {
            Value::Int(i) => i,
            other => {
                return Err(self.code_error(&format!(
                    "STRFORM: 三连记号角色变量 {role} 不是整型: {other:?}"
                )))
            }
        };
        let Some(id) = self.sys.resolve(variable) else {
            return Err(self.code_error(&format!("STRFORM: 系统字符串变量 {variable} 缺失")));
        };
        let value = self.sys.read_str(id, &[role_id])?;
        out.extend_from_slice(value.units());
        Ok(())
    }

    /// 解析 `expr[,width[,LEFT|RIGHT]]` 并交 form_render 渲染（Curly/Percent 共用）。
    /// `curly=true` 时主表达式须数值型，`curly=false` 时须字符串型
    /// （C# StrForm.cs:310-315/330-335；4.981 fork 增补浮点放行见 FormStringTerm.kt:230-243）。
    fn render_conversion(&mut self, inner: &str, out: &mut Vec<u16>, curly: bool) -> Result<(), ErbError> {
        let parts = split_top_commas(inner);
        let expr = parts.first().map(|s| s.trim()).unwrap_or("");
        if expr.is_empty() {
            return Err(self.code_error("STRFORM: 表单转换缺少表达式"));
        }
        let value = self.eval_runtime_expr(expr)?;
        if curly && !matches!(value, Value::Int(_) | Value::Real(_)) {
            return Err(self.code_error("STRFORM: { } 内的表达式不是数值型"));
        }
        if !curly && !matches!(value, Value::Str(_)) {
            return Err(self.code_error("STRFORM: % % 内的表达式不是字符串型"));
        }
        let width = if parts.len() >= 2 && !parts[1].trim().is_empty() {
            let wv = self.eval_runtime_expr(parts[1].trim())?;
            Some(as_i64(&wv)?)
        } else {
            None
        };
        let left = if parts.len() >= 3 {
            let tok = parts[2].trim();
            if tok.eq_ignore_ascii_case("LEFT") {
                true
            } else if tok.eq_ignore_ascii_case("RIGHT") {
                false
            } else {
                return Err(self.code_error(&format!(
                    "STRFORM: 对齐记号只能是 LEFT/RIGHT，得到 \"{tok}\""
                )));
            }
        } else {
            false
        };
        render_conv_i64_with_strlen(&value, width, left, out, strlen_cp932)
    }
}

/// 从 `start` 起寻找 `{...}`（`braces=true`，统计花括号嵌套）或 `%...%`（`braces=false`）的闭合位置。
/// 两者共用同一套双引号字符串与反斜杠转义跳过口径（`FormStringTerm` 词法切分）。
fn find_conversion_end(chars: &[char], start: usize, braces: bool, delim: char) -> Option<usize> {
    let mut j = start;
    let mut brace = 1i32;
    let mut in_str = false;
    let mut esc = false;
    while j < chars.len() {
        let ch = chars[j];
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if braces && ch == '{' {
            brace += 1;
        } else if braces && ch == '}' {
            brace -= 1;
            if brace == 0 {
                return Some(j);
            }
        } else if !braces && ch == delim {
            return Some(j);
        }
        j += 1;
    }
    None
}
/// 顶层逗号切分（尊重 `()`/`[]`/`{}` 嵌套与字符串字面量；函数调用参数内逗号不切）。
fn split_top_commas(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for (idx, &c) in chars.iter().enumerate() {
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(chars[start..idx].iter().collect());
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(chars[start..].iter().collect());
    parts
}

/// 在 `\@cond?真#假\@` 内层找顶层 `?` 与分支分隔符；返回 `(问号位, 分隔位)`，
/// 无分隔符时第二项 = 串长（假支空）；无 `?` 返回 None。
/// 权威分隔符是 `#`（C# LexicalAnalyzer.cs:1241；Kotlin LexicalAnalyzer.kt:875）；
/// 历史移植的 `:` 继续兼容，避免破坏既有调用方。
fn yen_separators(inner: &[char]) -> Option<(usize, usize)> {
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    let mut question: Option<usize> = None;
    let mut legacy_colon: Option<usize> = None;
    for (idx, &c) in inner.iter().enumerate() {
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '?' if depth == 0 && question.is_none() => question = Some(idx),
            '#' if depth == 0 && question.is_some() => return Some((question.unwrap(), idx)),
            ':' if depth == 0 && question.is_some() && legacy_colon.is_none() => {
                legacy_colon = Some(idx)
            }
            _ => {}
        }
    }
    let q = question?;
    Some((q, legacy_colon.unwrap_or(inner.len())))
}

/// 表单条件真值：`cond == 0` 取假支（form_render::yen_at_selects_false 同口径）。
fn truthy(v: &Value) -> bool {
    match v {
        Value::Int(i) => *i != 0,
        Value::Real(r) => r.0 != 0.0,
        Value::Str(s) => !s.units().is_empty(),
    }
}

/// 宽度表达式 → i64（表单宽度按整数求值，Kotlin `reduceIntegerTerm`）。
fn as_i64(v: &Value) -> Result<i64, ErbError> {
    match v {
        Value::Int(i) => Ok(*i),
        Value::Real(r) => Ok(rusera_vm_types::double_to_long(r.0)),
        _ => Err(ErbError::Exec {
            kind: rusera_vm_types::ExecErrorKind::InvalidOperand,
            message: ErbStr::from_str("STRFORM 宽度必须是数值"),
            line: -1,
        }),
    }
}

fn push_utf16(out: &mut Vec<u16>, c: char) {
    let mut buf = [0u16; 2];
    for u in c.encode_utf16(&mut buf) {
        out.push(*u);
    }
}

#[cfg(test)]
mod real_width_tests {
    use super::*;

    #[test]
    fn as_i64_real_uses_dotnet_double_to_long_boundaries() {
        // C# x64 (long)double：区间内截断，NaN/越界统一 i64::MIN。
        for (value, expected) in [
            (f64::NAN, i64::MIN),
            (1e20, i64::MIN),
            (f64::INFINITY, i64::MIN),
            (f64::NEG_INFINITY, i64::MIN),
            (3.9, 3),
            (-2.9, -2),
        ] {
            let got = as_i64(&Value::Real(rusera_vm_types::ErbReal(value)))
                .expect("real width must be numeric");
            assert_eq!(got, expected, "value={value}");
        }
    }
}
