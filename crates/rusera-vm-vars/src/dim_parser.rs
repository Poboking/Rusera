//! `#DIM`/`#DIMS`/`#DIMF` 声明头与维度解析纯核（源 `core/vars/UserVariables.kt`
//! `DimParser`/`DimSpec`，`:43-109` 与 `:488-612` 的关键字规则、`:620-647` 的逗号维度段）。
//!
//! ## 落地边界（纯域、零外部依赖）
//! - 已落地：声明前缀（`#DIM` 整型 / `#DIMS` 字符串 / `#DIMF` 浮点）、七个修饰关键字
//!   （`CONST/REF/DYNAMIC/STATIC/GLOBAL/SAVEDATA/CHARADATA`）的冲突与作用域校验、变量名、
//!   逗号分隔的维度段（REF 每逗号记 0、末维可空），以及多维下标展平
//!   [`flatten_indices`]（Kotlin `:2289-2293`）。
//! - 维度表达式折叠：[`parse_dim_declaration_with_config`] 可注入 [`DimParseConfig`]
//!   （宏/整型常量/函数文件夹，见 [`crate::dim_fold`]），非字面量维度经 [`eval_dim_expr`] 折叠；
//!   未注入或不可解时显式返回 [`DimParseError::UnresolvedDimension`]，不静默当成 0 维。
//! - `=` 后初值段：本核收集**字面量**初值到 [`DimSpec::defaults_int`]/[`DimSpec::defaults_str`]/
//!   [`DimSpec::defaults_float`]（对齐 Kotlin `:54-69` 字段形态；`#DIMF` 单值全格广播、多值拒绝）。
//!   宏/函数/运算初值表达式（Kotlin `ReduceArguments` 千余行）仍由 boot/erbcc 注入完整折叠承接；
//!   遇到本核未消费的 token 时置 [`DimSpec::defaults_unresolved`]，调用方不得把部分字面量当完整初值。
//! - 本核只产结构化 [`DimSpec`]，不分配 store 槽位（变量分配在 `rusera-vm-store`，禁改）；
//!   装载层可把 [`DimSpec`] 投影成 [`crate::UserDimDecl`] 喂 `DimVarSizes::with_user_decls`。

use std::fmt;

use crate::dim_fold::{eval_dim_expr, DimParseConfig};

/// 一条用户变量 `#DIM` 声明的结构化头（对齐 Kotlin `DimSpec`，`UserVariables.kt:43-109`）。
///
/// 不 derive `Eq`：[`Self::defaults_float`] 为 `Option<f64>`（浮点无全序相等）。
#[derive(Clone, Debug, PartialEq)]
pub struct DimSpec {
    pub name: String,
    /// `#DIMS` 字符串变量；与 [`Self::is_float`] 互斥，两者皆 false 为整型。
    pub is_str: bool,
    /// `#DIMF` 浮点变量（4.981 fork 新增；判断顺序优先于 `is_str`，见 Kotlin `:73-77`）。
    pub is_float: bool,
    /// 各维长度（元素维，不含角色位置）；空 = 0 维标量。REF 变量为全 0（Kotlin `:41`）。
    pub dims: Vec<i64>,
    pub is_const: bool,
    pub is_ref: bool,
    pub is_global: bool,
    pub is_savedata: bool,
    pub is_chara_data: bool,
    pub is_static: bool,
    /// 是否位于函数体内（Kotlin `DimParser.parse` 的 `isPrivate` 入参，非声明关键字）。
    pub is_private: bool,
    /// 整型初值（`=` 后逗号分隔字面量；Kotlin `defaultsInt: LongArray?`，`:54`）。
    pub defaults_int: Vec<i64>,
    /// 字符串初值（Kotlin `defaultsStr: List<String>?`，`:55`）。
    pub defaults_str: Vec<String>,
    /// `#DIMF` 浮点初值（单值全格广播；Kotlin `defaultsFloat: Double?`，`:69`）。
    pub defaults_float: Option<f64>,
    /// `=` 后存在本核不负责折叠的非字面量/类型不匹配 token（表达式、常量、宏等）。
    /// 为 `true` 时三个 `defaults_*` 只是已扫描的字面前缀，不能当作完整初值。
    pub defaults_unresolved: bool,
}

impl DimSpec {
    /// 维度数（Kotlin `DimSpec.dimension`，`:79`）。
    pub fn dimension(&self) -> usize {
        self.dims.len()
    }

    /// 总元素数（Kotlin `DimSpec.totalSize`，`:81-86`；空维乘积为 1）。
    pub fn total_size(&self) -> i64 {
        self.dims.iter().product()
    }

    /// 初值段被本核留下未折叠时的结构化种类；完整字面量初值返回 `None`。
    ///
    /// 字符串变量（`#DIMS`）→ [`DimErrorKind::UnresolvedStringConstant`]；整型变量（`#DIM`）→
    /// [`DimErrorKind::UnresolvedIntConstant`]；`#DIMF` 浮点通道不属这两类，归
    /// [`DimErrorKind::Other`]。该方法只读 [`Self::defaults_unresolved`]，不改变既有解析成败。
    pub fn defaults_unresolved_kind(&self) -> Option<DimErrorKind> {
        if !self.defaults_unresolved {
            return None;
        }
        Some(if self.is_float {
            DimErrorKind::Other
        } else if self.is_str {
            DimErrorKind::UnresolvedStringConstant
        } else {
            DimErrorKind::UnresolvedIntConstant
        })
    }
}

/// `#DIM` 解析失败 / 初值未折叠的结构化分类（控制流只按 kind，不匹配文案）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DimErrorKind {
    /// 维度/整型初值需要尚不可得的整数常量（未注入折叠配置或常量未命中）。
    UnresolvedIntConstant,
    /// 字符串初值仍有本核未折叠的常量/表达式片段。
    UnresolvedStringConstant,
    /// 其它解析错误（命名、关键字、数值范围、格式、未闭合字符串等）。
    Other,
}

impl DimErrorKind {
    /// 两类“可等下一轮常量解析”的 kind；其余归立即失败。
    pub fn is_unresolved_constant(self) -> bool {
        matches!(self, Self::UnresolvedIntConstant | Self::UnresolvedStringConstant)
    }
}

/// `#DIM` 声明解析错误（消息对齐 Kotlin `CodeEE` 中文文案，便于对拍）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DimParseError {
    /// 未知声明前缀（非 `#DIM`/`#DIMS`/`#DIMF`）。
    UnknownKeyword(String),
    /// 关键字之后缺少变量名。
    MissingName,
    /// 维度列表格式错误（缺逗号/缺尺寸表达式/尾随逗号等）。
    MalformedDimension(String),
    /// 维度不是整数字面量（宏/常量/表达式），需注入折叠配置的完整解析器。
    UnresolvedDimension(String),
    /// REF 变量的尺寸表达式只能是 0。
    InvalidRefDimension(i64),
    /// 关键字冲突、作用域非法或重复（消息为 Kotlin 原始中文）。
    Conflict(String),
}

impl DimParseError {
    /// 结构化错误分类；`Display` 文案保持原样，调用方不按文案片段判定控制流。
    pub fn kind(&self) -> DimErrorKind {
        match self {
            Self::UnresolvedDimension(_) => DimErrorKind::UnresolvedIntConstant,
            _ => DimErrorKind::Other,
        }
    }
}

impl fmt::Display for DimParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownKeyword(k) => write!(f, "未知的 #DIM 关键字 {k}"),
            Self::MissingName => write!(f, "#DIM 后面缺少变量名"),
            Self::MalformedDimension(d) => write!(f, "尺寸列表格式错误：{d}"),
            Self::UnresolvedDimension(d) => {
                write!(f, "维度表达式 {d} 非整数字面量，需宏/常量折叠配置")
            }
            Self::InvalidRefDimension(n) => write!(f, "REF 变量维度只能为 0，得到 {n}"),
            Self::Conflict(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for DimParseError {}

/// 极简词法 token（声明头 + 字面量维度够用；不移植 ErbLexer）。
#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Word(String),
    Number(i64),
    Comma,
    Eq,
    /// 字符串字面量（`=` 后的默认值）。
    Str(String),
}

fn tokenize(body: &str) -> Result<Vec<Tok>, DimParseError> {
    let mut out = Vec::new();
    let mut chars = body.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == ',' {
            out.push(Tok::Comma);
            chars.next();
            continue;
        }
        if c == '=' {
            out.push(Tok::Eq);
            chars.next();
            continue;
        }
        if c == '"' {
            chars.next();
            let mut s = String::new();
            let mut closed = false;
            while let Some(d) = chars.next() {
                if d == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        s.push('"');
                    } else {
                        closed = true;
                        break;
                    }
                } else {
                    s.push(d);
                }
            }
            if !closed {
                return Err(DimParseError::MalformedDimension(
                    "字符串字面量未闭合".into(),
                ));
            }
            out.push(Tok::Str(s));
            continue;
        }
        let mut raw = String::new();
        while let Some(&d) = chars.peek() {
            if d.is_whitespace() || d == ',' || d == '=' || d == '"' {
                break;
            }
            raw.push(d);
            chars.next();
        }
        if !raw.is_empty() && raw.chars().all(|d| d.is_ascii_digit()) {
            let value = raw.parse::<i64>().map_err(|_| {
                DimParseError::MalformedDimension(format!("整数字面量超出 i64 范围：{raw}"))
            })?;
            out.push(Tok::Number(value));
        } else {
            out.push(Tok::Word(raw));
        }
    }
    Ok(out)
}

/// 七个声明关键字的大写归一（Kotlin `DimParser.KEYWORDS`，`:493`）。
fn keyword_of(word: &str) -> Option<&'static str> {
    match word.to_ascii_uppercase().as_str() {
        "CONST" => Some("CONST"),
        "REF" => Some("REF"),
        "DYNAMIC" => Some("DYNAMIC"),
        "STATIC" => Some("STATIC"),
        "GLOBAL" => Some("GLOBAL"),
        "SAVEDATA" => Some("SAVEDATA"),
        "CHARADATA" => Some("CHARADATA"),
        _ => None,
    }
}

/// 解析一条 `#DIM` 声明（无折叠配置；对齐 Kotlin `DimParser.parse(keyword, body, isPrivate)`，`:500`）。
pub fn parse_dim_declaration(
    keyword: &str,
    body: &str,
    is_private: bool,
) -> Result<DimSpec, DimParseError> {
    parse_dim_declaration_with_config(keyword, body, is_private, None)
}

/// 解析一条 `#DIM` 声明，可注入 [`DimParseConfig`] 折叠宏/常量/函数维度表达式。
///
/// `keyword` 为行首前缀（`#DIM`/`#DIMS`/`#DIMF`，大小写不敏感）；`body` 为前缀之后的整行文本；
/// `is_private` 表示是否位于函数体内（决定 DYNAMIC/STATIC 与 GLOBAL/SAVEDATA/CHARADATA 的作用域门控）。
pub fn parse_dim_declaration_with_config(
    keyword: &str,
    body: &str,
    is_private: bool,
    config: Option<&DimParseConfig>,
) -> Result<DimSpec, DimParseError> {
    let norm = keyword.trim().to_ascii_uppercase();
    let is_float = norm == "#DIMF";
    let is_str = match norm.as_str() {
        "#DIM" | "#DIMF" => false,
        "#DIMS" => true,
        other => return Err(DimParseError::UnknownKeyword(other.to_string())),
    };

    let tokens = tokenize(body)?;
    let mut i = 0usize;

    let mut const_ = false;
    let mut ref_ = false;
    let mut global = false;
    let mut save = false;
    let mut chara = false;
    let mut static_ = true;
    let mut scope_seen = false;

    // 修饰关键字循环（Kotlin :538-612）。
    while i < tokens.len() {
        let kw = match &tokens[i] {
            Tok::Word(w) => keyword_of(w),
            _ => None,
        };
        let Some(kw) = kw else { break };
        i += 1;
        match kw {
            "CONST" => {
                if chara {
                    return Err(DimParseError::Conflict("CONST 与 CHARADATA 冲突".into()));
                }
                if global {
                    return Err(DimParseError::Conflict("CONST 与 GLOBAL 冲突".into()));
                }
                if save {
                    return Err(DimParseError::Conflict("CONST 与 SAVEDATA 冲突".into()));
                }
                if ref_ {
                    return Err(DimParseError::Conflict("CONST 与 REF 冲突".into()));
                }
                if !static_ {
                    return Err(DimParseError::Conflict("CONST 与 DYNAMIC 冲突".into()));
                }
                if const_ {
                    return Err(DimParseError::Conflict("关键字重复：CONST".into()));
                }
                const_ = true;
            }
            "REF" => {
                if scope_seen && static_ {
                    return Err(DimParseError::Conflict("REF 与 STATIC 冲突".into()));
                }
                if chara {
                    return Err(DimParseError::Conflict("REF 与 CHARADATA 冲突".into()));
                }
                if global {
                    return Err(DimParseError::Conflict("REF 与 GLOBAL 冲突".into()));
                }
                if save {
                    return Err(DimParseError::Conflict("REF 与 SAVEDATA 冲突".into()));
                }
                if const_ {
                    return Err(DimParseError::Conflict("REF 与 CONST 冲突".into()));
                }
                if ref_ {
                    return Err(DimParseError::Conflict("关键字重复：REF".into()));
                }
                ref_ = true;
                static_ = false;
            }
            "DYNAMIC" => {
                if !is_private {
                    return Err(DimParseError::Conflict(
                        "DYNAMIC 只能用于函数内的变量声明".into(),
                    ));
                }
                if chara {
                    return Err(DimParseError::Conflict("DYNAMIC 与 CHARADATA 冲突".into()));
                }
                if const_ {
                    return Err(DimParseError::Conflict("DYNAMIC 与 CONST 冲突".into()));
                }
                if scope_seen {
                    if static_ {
                        return Err(DimParseError::Conflict(
                            "STATIC 与 DYNAMIC 不能同时指定".into(),
                        ));
                    }
                    return Err(DimParseError::Conflict("关键字重复：DYNAMIC".into()));
                }
                scope_seen = true;
                static_ = false;
            }
            "STATIC" => {
                if !is_private {
                    return Err(DimParseError::Conflict(
                        "STATIC 只能用于函数内的变量声明".into(),
                    ));
                }
                if chara {
                    return Err(DimParseError::Conflict("STATIC 与 CHARADATA 冲突".into()));
                }
                if scope_seen {
                    if !static_ {
                        return Err(DimParseError::Conflict(
                            "STATIC 与 DYNAMIC 不能同时指定".into(),
                        ));
                    }
                    return Err(DimParseError::Conflict("关键字重复：STATIC".into()));
                }
                if ref_ {
                    return Err(DimParseError::Conflict("STATIC 与 REF 冲突".into()));
                }
                scope_seen = true;
                static_ = true;
            }
            "GLOBAL" => {
                if is_private {
                    return Err(DimParseError::Conflict("GLOBAL 不能用于函数内的变量声明".into()));
                }
                if chara {
                    return Err(DimParseError::Conflict("GLOBAL 与 CHARADATA 冲突".into()));
                }
                if ref_ {
                    return Err(DimParseError::Conflict("GLOBAL 与 REF 冲突".into()));
                }
                if const_ {
                    return Err(DimParseError::Conflict("GLOBAL 与 CONST 冲突".into()));
                }
                if scope_seen {
                    return Err(DimParseError::Conflict(
                        "GLOBAL 不能与 STATIC/DYNAMIC 同时指定".into(),
                    ));
                }
                global = true;
            }
            "SAVEDATA" => {
                if is_private {
                    return Err(DimParseError::Conflict(
                        "SAVEDATA 不能用于函数内的变量声明".into(),
                    ));
                }
                if scope_seen {
                    return Err(DimParseError::Conflict(
                        "SAVEDATA 不能与 STATIC/DYNAMIC 同时指定".into(),
                    ));
                }
                if ref_ {
                    return Err(DimParseError::Conflict("SAVEDATA 与 REF 冲突".into()));
                }
                if const_ {
                    return Err(DimParseError::Conflict("SAVEDATA 与 CONST 冲突".into()));
                }
                if save {
                    return Err(DimParseError::Conflict("关键字重复：SAVEDATA".into()));
                }
                save = true;
            }
            "CHARADATA" => {
                if is_private {
                    return Err(DimParseError::Conflict(
                        "CHARADATA 不能用于函数内的变量声明".into(),
                    ));
                }
                if ref_ {
                    return Err(DimParseError::Conflict("CHARADATA 与 REF 冲突".into()));
                }
                if const_ {
                    return Err(DimParseError::Conflict("CHARADATA 与 CONST 冲突".into()));
                }
                if scope_seen {
                    return Err(DimParseError::Conflict(
                        "CHARADATA 不能与 STATIC/DYNAMIC 同时指定".into(),
                    ));
                }
                if global {
                    return Err(DimParseError::Conflict("CHARADATA 与 GLOBAL 冲突".into()));
                }
                if chara {
                    return Err(DimParseError::Conflict("关键字重复：CHARADATA".into()));
                }
                chara = true;
            }
            _ => unreachable!("keyword_of 只返回七个关键字"),
        }
    }

    // 变量名（Kotlin :614-616）。
    let name = match tokens.get(i) {
        Some(Tok::Word(w)) => w.clone(),
        _ => return Err(DimParseError::MissingName),
    };
    i += 1;

    // 逗号分隔维度段（Kotlin :620-647）；遇 `=` 进入默认值段，维度解析停止。
    // 维度段可能是函数调用/算术表达式（`VARSIZE(PALAM, 1)`、`(A+B)*2`），其内部逗号位于括号
    // 深度内，故按括号深度聚合整段后交 [`eval_dim_expr`] 求值（r19）；只有深度 0 的顶层逗号/`=`
    // 才是段界。
    let mut dims = Vec::new();
    while i < tokens.len() {
        if matches!(tokens[i], Tok::Eq) {
            break;
        }
        if !matches!(tokens[i], Tok::Comma) {
            return Err(DimParseError::MalformedDimension(format!(
                "{} 后维度列表格式错误",
                name
            )));
        }
        i += 1; // 消费段前逗号

        // 聚合本段：扫描到括号深度 0 的顶层逗号或 `=`；括号内逗号（函数实参）并入本段。
        let seg_start = i;
        let mut depth = 0i32;
        while i < tokens.len() {
            match &tokens[i] {
                Tok::Word(w) => {
                    // 极简词法把 `(` `)` 并入 Word（见 tokenize），按 Word 内括号计数维护深度；
                    // 字符串实参是独立 Tok::Str，其内部括号不参与计数。
                    let open = w.chars().filter(|c| *c == '(').count() as i32;
                    let close = w.chars().filter(|c| *c == ')').count() as i32;
                    depth = (depth + open - close).max(0);
                    i += 1;
                }
                Tok::Comma if depth == 0 => break,
                Tok::Eq if depth == 0 => break,
                _ => i += 1,
            }
        }
        let seg = &tokens[seg_start..i];

        if ref_ {
            dims.push(0); // REF 每逗号记一维 0（Kotlin :637）
            if seg.is_empty() {
                // 尾随/连续逗号或逗号后即 `=`：旧实现先记 0 再跳过，此处保持。
                continue;
            }
            let n = eval_dim_segment(seg, config)?;
            if n != 0 {
                return Err(DimParseError::InvalidRefDimension(n));
            }
            continue;
        }

        if seg.is_empty() {
            return Err(DimParseError::MalformedDimension(format!(
                "{} 在第 {} 个逗号后缺少尺寸表达式",
                name,
                dims.len() + 1
            )));
        }
        let n = eval_dim_segment(seg, config)?;
        dims.push(n);
    }

    let (defaults_int, defaults_str, defaults_float, defaults_unresolved) =
        parse_defaults(&tokens, &mut i, is_float)?;

    Ok(DimSpec {
        name,
        is_str,
        is_float,
        dims,
        is_const: const_,
        is_ref: ref_,
        is_global: global,
        is_savedata: save,
        is_chara_data: chara,
        is_static: static_,
        is_private,
        defaults_int,
        defaults_str,
        defaults_float,
        defaults_unresolved,
    })
}

/// 求值一个已聚合的维度段（可能含函数调用/算术表达式，r19）。
///
/// 单 token 非负整数走字面量快路径（保留负数报错口径）；其余形态还原为表达式文本交
/// [`eval_dim_expr`] 折叠（需注入 [`DimParseConfig`]，未注入时显式 [`DimParseError::UnresolvedDimension`]）。
fn eval_dim_segment(
    seg: &[Tok],
    config: Option<&DimParseConfig>,
) -> Result<i64, DimParseError> {
    if seg.len() == 1 {
        if let Tok::Number(n) = seg[0] {
            return if n >= 0 {
                Ok(n)
            } else {
                Err(DimParseError::MalformedDimension(format!("负维度 {n}")))
            };
        }
    }
    let text = segment_to_expr(seg);
    let Some(cfg) = config else {
        return Err(DimParseError::UnresolvedDimension(text));
    };
    match eval_dim_expr(&text, cfg) {
        Some(n) if n >= 0 => Ok(n),
        Some(n) => Err(DimParseError::MalformedDimension(format!("负维度 {n}"))),
        None => Err(DimParseError::UnresolvedDimension(text)),
    }
}

/// 把聚合段的 token 还原为 [`eval_dim_expr`] 可词法的表达式文本（空格连接；字符串字面量补回
/// 引号，逗号/括号/运算符原样保留——极简 tokenize 把括号与运算符并入 `Word`，故这里只还原五变体）。
fn segment_to_expr(seg: &[Tok]) -> String {
    seg.iter()
        .map(|t| match t {
            Tok::Word(w) => w.clone(),
            Tok::Number(n) => n.to_string(),
            Tok::Str(s) => format!("\"{}\"", s.replace('"', "\"\"")),
            Tok::Comma => ",".to_string(),
            Tok::Eq => "=".to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 解析 `=` 后的字面量初值段（对齐 Kotlin `defaultsInt/defaultsStr/defaultsFloat` 字段形态）。
///
/// 本核只收字面量（整数/浮点/字符串/逗号列表）；宏/函数/运算初值表达式（Kotlin `ReduceArguments`）
/// 由 boot/erbcc 的完整折叠承接。凡遇到本核不能消费的 token（包括整型初值里的非整浮点），
/// 都继续扫描但置 `unresolved = true`，绝不把半截收集结果假装成完整初值。
/// `#DIMF` 浮点初值为单值全格广播，出现第二个值报错（Kotlin `:63` 多值拒绝）。
fn parse_defaults(
    tokens: &[Tok],
    i: &mut usize,
    is_float: bool,
) -> Result<(Vec<i64>, Vec<String>, Option<f64>, bool), DimParseError> {
    let mut ints = Vec::new();
    let mut strs = Vec::new();
    let mut float: Option<f64> = None;
    let mut unresolved = false;
    if !matches!(tokens.get(*i), Some(Tok::Eq)) {
        return Ok((ints, strs, float, unresolved));
    }
    *i += 1; // 消费 '='
    if *i >= tokens.len() {
        return Ok((ints, strs, float, true));
    }
    while *i < tokens.len() {
        match &tokens[*i] {
            Tok::Comma => {
                *i += 1;
            }
            Tok::Eq => {
                unresolved = true;
                *i += 1;
            }
            Tok::Str(s) => {
                if is_float {
                    return Err(DimParseError::MalformedDimension(
                        "#DIMF 浮点初值不能是字符串".into(),
                    ));
                }
                strs.push(s.clone());
                *i += 1;
            }
            Tok::Number(n) => {
                if is_float {
                    if float.is_some() {
                        return Err(DimParseError::MalformedDimension(
                            "#DIMF 浮点初值只允许单值（全格广播）".into(),
                        ));
                    }
                    float = Some(*n as f64);
                } else {
                    ints.push(*n);
                }
                *i += 1;
            }
            Tok::Word(w) => {
                // 浮点字面量（`1.5` 被词法归为 Word）或整数字面量；其它 token 标为未折叠。
                if let Ok(f) = w.parse::<f64>() {
                    if !f.is_finite() {
                        return Err(DimParseError::MalformedDimension(
                            format!("数值初值非有限数：{w}"),
                        ));
                    }
                    if is_float {
                        if float.is_some() {
                            return Err(DimParseError::MalformedDimension(
                                "#DIMF 浮点初值只允许单值（全格广播）".into(),
                            ));
                        }
                        float = Some(f);
                    } else if f.fract() == 0.0 {
                        // Rust 的 f64 as i64 对越界饱和；声明初值必须精确落在 i64 内，越界显式拒绝。
                        if f < -9_223_372_036_854_775_808.0 || f >= 9_223_372_036_854_775_808.0 {
                            return Err(DimParseError::MalformedDimension(
                                format!("整数初值超出 i64 范围：{w}"),
                            ));
                        }
                        ints.push(f as i64);
                    } else {
                        unresolved = true;
                    }
                } else {
                    unresolved = true;
                }
                *i += 1;
            }
        }
    }
    Ok((ints, strs, float, unresolved))
}

/// 解析整行 `#DIM` 声明（自动识别行首前缀，允许前导空白；对齐 `parse_dim_declaration`）。
pub fn parse_dim_line(line: &str, is_private: bool) -> Result<DimSpec, DimParseError> {
    parse_dim_line_with_config(line, is_private, None)
}

/// 解析整行 `#DIM` 声明并注入折叠配置（见 [`parse_dim_declaration_with_config`]）。
pub fn parse_dim_line_with_config(
    line: &str,
    is_private: bool,
    config: Option<&DimParseConfig>,
) -> Result<DimSpec, DimParseError> {
    let trimmed = line.trim();
    let mut split = trimmed.splitn(2, |c: char| c.is_whitespace());
    let keyword = split.next().unwrap_or("");
    let body = split.next().unwrap_or("");
    parse_dim_declaration_with_config(keyword, body, is_private, config)
}

/// 多维下标展平（忠实 Kotlin `UserVariables.kt:2289-2293`，行主序/C 序）。
///
/// `indices[start + i]` 为第 `i` 维下标，`dims[i]` 为该维长度；调用方保证
/// `start + dims.len() <= indices.len()` 且各维长度为正（越界同 Kotlin 直接 panic）。
pub fn flatten_indices(indices: &[i64], start: usize, dims: &[i64]) -> i64 {
    let mut idx = 0i64;
    for (i, dim) in dims.iter().enumerate() {
        idx = idx * dim + indices[start + i];
    }
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_global_savedata_int_dims() {
        let spec = parse_dim_line("#DIM GLOBAL SAVEDATA MYINT, 4, 3", false).unwrap();
        assert_eq!(spec.name, "MYINT");
        assert!(!spec.is_str && !spec.is_float);
        assert_eq!(spec.dims, vec![4, 3]);
        assert!(spec.is_global && spec.is_savedata);
        assert!(!spec.is_const && !spec.is_ref && spec.is_static);
        assert_eq!(spec.dimension(), 2);
        assert_eq!(spec.total_size(), 12);
    }

    #[test]
    fn parses_dims_const_string_and_dimf_float() {
        let s = parse_dim_line("#DIMS CONST S, 10", false).unwrap();
        assert_eq!(s.name, "S");
        assert!(s.is_str && s.is_const);
        assert_eq!(s.dims, vec![10]);

        let f = parse_dim_line("#DIMF F, 2", false).unwrap();
        assert_eq!(f.name, "F");
        assert!(f.is_float && !f.is_str);
        assert_eq!(f.dims, vec![2]);
    }

    #[test]
    fn parses_ref_empty_dims() {
        // `#DIM REF X,,` → 两个 0 维（Kotlin :627-639 语料 集合.ERB:121）。
        let spec = parse_dim_line("#DIM REF X,,", false).unwrap();
        assert!(spec.is_ref);
        assert_eq!(spec.dims, vec![0, 0]);
        assert!(!spec.is_static);
    }

    #[test]
    fn rejects_keyword_conflicts_and_scope() {
        assert!(matches!(
            parse_dim_line("#DIM CONST GLOBAL X, 1", false),
            Err(DimParseError::Conflict(_))
        ));
        assert!(matches!(
            parse_dim_line("#DIM DYNAMIC X, 1", false),
            Err(DimParseError::Conflict(_))
        ));
        assert!(matches!(
            parse_dim_line("#DIM GLOBAL X, 1", true),
            Err(DimParseError::Conflict(_))
        ));
        assert!(matches!(
            parse_dim_line("#DIM STATIC X, 1", false),
            Err(DimParseError::Conflict(_))
        ));
        // 函数体内 DYNAMIC/STATIC 合法。
        assert!(parse_dim_line("#DIM DYNAMIC X, 1", true).is_ok());
        assert!(parse_dim_line("#DIM STATIC X, 1", true).is_ok());
    }

    #[test]
    fn rejects_unknown_keyword_and_missing_name() {
        assert!(matches!(
            parse_dim_line("#FOO X, 1", false),
            Err(DimParseError::UnknownKeyword(_))
        ));
        assert!(matches!(
            parse_dim_line("#DIM", false),
            Err(DimParseError::MissingName)
        ));
    }

    #[test]
    fn non_literal_dimension_is_explicitly_unresolved() {
        // 宏/常量维度需注入折叠配置；本核不静默当成 0 维。
        let err = parse_dim_line("#DIM X, PALAM", false).unwrap_err();
        assert!(matches!(err, DimParseError::UnresolvedDimension(_)));
    }

    #[test]
    fn config_folds_macro_and_constant_dimensions() {
        let cfg = DimParseConfig::new()
            .with_int_const("PALAM", 3)
            .with_macro("SZ", "2 + 1");
        let spec =
            parse_dim_line_with_config("#DIM X, PALAM, SZ", false, Some(&cfg)).unwrap();
        assert_eq!(spec.dims, vec![3, 3]);
        // 未注入 config 时仍显式 Unresolved（r11 行为不变）。
        assert!(matches!(
            parse_dim_declaration("#DIM", "X, PALAM", false),
            Err(DimParseError::UnresolvedDimension(_))
        ));
    }

    #[test]
    fn literal_defaults_are_collected_by_type() {
        let ints = parse_dim_line("#DIM X, 2 = 1, 2", false).unwrap();
        assert_eq!(ints.defaults_int, vec![1, 2]);
        assert!(ints.defaults_str.is_empty() && ints.defaults_float.is_none());
        assert!(!ints.defaults_unresolved);

        let strs = parse_dim_line("#DIMS S, 1 = \"a\", \"b\"", false).unwrap();
        assert_eq!(strs.defaults_str, vec!["a", "b"]);
        assert!(!strs.defaults_unresolved);

        let f = parse_dim_line("#DIMF F, 1 = 1.5", false).unwrap();
        assert_eq!(f.defaults_float, Some(1.5));
        assert!(!f.defaults_unresolved);
        // #DIMF 多值初值拒绝（单值全格广播，Kotlin :63）。
        assert!(parse_dim_line("#DIMF F, 2 = 1.0, 2.0", false).is_err());
    }

    #[test]
    fn nonliteral_or_mismatched_defaults_are_flagged_unresolved() {
        let int_fraction = parse_dim_line("#DIM X, 1 = 1.5", false).unwrap();
        assert!(int_fraction.defaults_unresolved);
        assert!(int_fraction.defaults_int.is_empty());

        let bare_word = parse_dim_line("#DIMS S, 1 = abc", false).unwrap();
        assert!(bare_word.defaults_unresolved);
        assert!(bare_word.defaults_str.is_empty());

        let constant_ref = parse_dim_line("#DIM X, 1 = MY_CONST", false).unwrap();
        assert!(constant_ref.defaults_unresolved);

        let expression = parse_dim_line("#DIM X, 1 = 1 + 2", false).unwrap();
        assert!(expression.defaults_unresolved);

        let trailing_nonliteral =
            parse_dim_line("#DIMS S, 2 = \"ok\", suffix_const", false).unwrap();
        assert!(trailing_nonliteral.defaults_unresolved);
        assert_eq!(trailing_nonliteral.defaults_str, vec!["ok"]);

        let empty_tail = parse_dim_line("#DIM X, 1 =", false).unwrap();
        assert!(empty_tail.defaults_unresolved);
    }

    #[test]
    fn string_literals_unescape_doubled_quotes_in_defaults_and_dimensions() {
        let defaults = parse_dim_line("#DIMS S, 2 = \"a\"\"b\", \"\"", false).unwrap();
        assert_eq!(defaults.defaults_str, vec!["a\"b", ""]);
        assert!(!defaults.defaults_unresolved);

        let mut sizes = std::collections::HashMap::new();
        sizes.insert("PALAM".to_string(), vec![10, 2]);
        let cfg = DimParseConfig::new().with_pure_static_folders(sizes, std::collections::HashMap::new());
        // segment_to_expr 必须把内嵌双引号重新转义为 ""，否则表达式在词法期截断。
        let spec =
            parse_dim_line_with_config("#DIM X, STRLENSU(\"a\"\"b\")", false, Some(&cfg)).unwrap();
        assert_eq!(spec.dims, vec![3]);

        assert!(matches!(
            parse_dim_line("#DIMS S, 1 = \"unterminated", false),
            Err(DimParseError::MalformedDimension(_))
        ));
    }

    #[test]
    fn structured_error_kinds_cover_unresolved_constants_and_other_errors() {
        // 维度中的未知整数常量：错误经 kind 判定，Display 文案保持原中文。
        let int_error = parse_dim_line("#DIM X, UNKNOWN_INT_CONST", false).unwrap_err();
        assert_eq!(int_error.kind(), DimErrorKind::UnresolvedIntConstant);
        assert!(int_error.kind().is_unresolved_constant());
        assert_eq!(
            int_error.to_string(),
            "维度表达式 UNKNOWN_INT_CONST 非整数字面量，需宏/常量折叠配置"
        );

        // 字符串/整型初值的未折叠常量：解析仍返回 DimSpec（完整折叠由装载层做），
        // 由 defaults_unresolved_kind 给出结构化 kind。
        let str_spec = parse_dim_line("#DIMS S, 1 = UNKNOWN_STR_CONST", false).unwrap();
        assert_eq!(
            str_spec.defaults_unresolved_kind(),
            Some(DimErrorKind::UnresolvedStringConstant)
        );
        assert!(str_spec
            .defaults_unresolved_kind()
            .is_some_and(DimErrorKind::is_unresolved_constant));
        let int_init = parse_dim_line("#DIM X, 1 = UNKNOWN_INT_CONST", false).unwrap();
        assert_eq!(
            int_init.defaults_unresolved_kind(),
            Some(DimErrorKind::UnresolvedIntConstant)
        );
        let complete = parse_dim_line("#DIMS S, 1 = \"ok\"", false).unwrap();
        assert_eq!(complete.defaults_unresolved_kind(), None);

        // 其它错误统一 Other，不被未解析常量谓词误收。
        let missing = parse_dim_line("#DIM", false).unwrap_err();
        assert_eq!(missing.kind(), DimErrorKind::Other);
        assert!(!missing.kind().is_unresolved_constant());
        assert_eq!(missing.to_string(), "#DIM 后面缺少变量名");
        let range = parse_dim_line("#DIM X, 1 = 1e19", false).unwrap_err();
        assert_eq!(range.kind(), DimErrorKind::Other);
        let malformed_quote =
            parse_dim_line("#DIMS S, 1 = \"unterminated", false).unwrap_err();
        assert_eq!(malformed_quote.kind(), DimErrorKind::Other);
        let empty_tail = parse_dim_line("#DIM X, 1 =", false).unwrap();
        assert_eq!(
            empty_tail.defaults_unresolved_kind(),
            Some(DimErrorKind::UnresolvedIntConstant)
        );
    }

    #[test]
    fn flatten_matches_kotlin_row_major() {
        assert_eq!(flatten_indices(&[1, 2], 0, &[2, 3]), 5);
        // start 偏移：indices 前部是角色位等额外下标。
        assert_eq!(flatten_indices(&[9, 1, 2], 1, &[2, 3]), 5);
        assert_eq!(flatten_indices(&[1, 2, 3], 0, &[2, 3, 4]), 23);
        // 0 维标量（空 dims）展平为 0。
        assert_eq!(flatten_indices(&[7], 0, &[]), 0);
    }

    #[test]
    fn aggregates_multi_token_dimension_segments() {
        use std::collections::HashMap;
        let mut sizes = HashMap::new();
        sizes.insert("PALAM".to_string(), vec![100, 200]);
        let cfg = DimParseConfig::new().with_pure_static_folders(sizes, HashMap::new());

        // 函数调用：内部逗号/括号按深度聚合，经 folder 求值（VARSIZE 第二参下标 1 → 200）。
        let spec = parse_dim_line_with_config("#DIM X, VARSIZE(PALAM, 1)", false, Some(&cfg)).unwrap();
        assert_eq!(spec.dims, vec![200]);
        // POWER 两参函数（内部逗号）。
        let spec = parse_dim_line_with_config("#DIM X, POWER(2, 10)", false, Some(&cfg)).unwrap();
        assert_eq!(spec.dims, vec![1024]);
        // 算术表达式（括号 + 运算符）经 eval 核。
        let spec = parse_dim_line_with_config("#DIM X, (2 + 3) * 4", false, Some(&cfg)).unwrap();
        assert_eq!(spec.dims, vec![20]);
        // 常量参与的表达式。
        let cfg_const = DimParseConfig::new().with_int_const("PALAM", 5);
        let spec = parse_dim_line_with_config("#DIM X, PALAM * 2", false, Some(&cfg_const)).unwrap();
        assert_eq!(spec.dims, vec![10]);
        // 聚合段后遇 `=` 正确进入默认值段（不吞等号/初值）。
        let spec =
            parse_dim_line_with_config("#DIM X, VARSIZE(PALAM, 1) = 7", false, Some(&cfg)).unwrap();
        assert_eq!(spec.dims, vec![200]);
        assert_eq!(spec.defaults_int, vec![7]);
        // 未注入 config：函数/表达式维度显式 Unresolved，不静默当 0 维。
        assert!(matches!(
            parse_dim_line("#DIM X, POWER(2, 10)", false),
            Err(DimParseError::UnresolvedDimension(_))
        ));
    }

    #[test]
    fn cjk_constant_identifiers_fold_in_dimensions() {
        // W28-L3 r24 P0：eraTW 常量名可为 CJK（DIM.ERH:212 `#DIM CONST 人物数量上限 = 200`），
        // 被 DIM.ERH:420 `#DIM SAVEDATA Activity_Duration, 人物数量上限` 引用。
        // 词法器必须接受 Unicode 标识符，否则 eval_dim_expr 在词法期返 None（r22 回归）。
        let cfg = DimParseConfig::new().with_int_const("人物数量上限", 200);
        let spec =
            parse_dim_line_with_config("#DIM SAVEDATA Activity_Duration, 人物数量上限", false, Some(&cfg))
                .unwrap();
        assert_eq!(spec.name, "Activity_Duration");
        assert_eq!(spec.dims, vec![200]);
        // CJK 常量参与算术表达式（如 `人物数量上限 + 10`、`10 * 人物数量上限 + 1`）。
        let spec = parse_dim_line_with_config("#DIM X, 人物数量上限 + 10", false, Some(&cfg)).unwrap();
        assert_eq!(spec.dims, vec![210]);
        let spec = parse_dim_line_with_config("#DIM X, 10 * 人物数量上限 + 1", false, Some(&cfg)).unwrap();
        assert_eq!(spec.dims, vec![2001]);
    }

    #[test]
    fn overflowing_dimension_and_initializer_numbers_are_rejected() {
        assert!(matches!(
            parse_dim_declaration("#DIM", "X, 99999999999999999999", false),
            Err(DimParseError::MalformedDimension(_))
        ));
        assert!(matches!(
            parse_dim_declaration("#DIM", "X, 1 = 1e19", false),
            Err(DimParseError::MalformedDimension(_))
        ));
        assert!(matches!(
            parse_dim_declaration("#DIMF", "X = 1e400", false),
            Err(DimParseError::MalformedDimension(_))
        ));
        assert!(parse_dim_declaration("#DIM", "X, 2 = -1", false).is_ok());
    }
}
