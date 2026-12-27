// getvar 动态表达式词法、AST 与递归下降解析器（独立于 KernelExec 求值入口）。
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ty {
    Int,
    Str,
}

#[derive(Clone, Copy)]
pub(super) enum UserSlot {
    Local,
    Global,
}

#[derive(Clone)]
pub(super) enum Target {
    LocalInt,
    LocalStr,
    ArgInt,
    ArgStr,
    Result,
    Count,
    SysInt { id: u32 },
    SysStr { id: u32 },
    Pseudo(PseudoVarId),
    User {
        slot: UserSlot,
        base: u32,
        len: u32,
        dims: [u32; 3],
        rank: u8,
        is_str: bool,
    },
    Unsupported(String),
}

#[derive(Clone)]
pub(super) struct VarInfo {
    /// 规范名（用户变量=声明名；系统/伪变量/特殊槽=大写规范名）。
    pub(super) name: String,
    pub(super) dim: u8,
    pub(super) is_chara: bool,
    pub(super) target: Target,
}

#[derive(Clone)]
pub(super) struct VarNode {
    pub(super) name: String,
    pub(super) target: Target,
    pub(super) indices: Vec<Ast>,
    pub(super) is_no_arg: bool,
}

#[derive(Clone)]
pub(super) enum Ast {
    Int(i64),
    Str(String),
    Var(VarNode),
    FuncCall { name: String, args: Vec<Ast> },
    Unary { op: char, operand: Box<Ast> },
    IncDec { operand: Box<Ast>, delta: i64, prefix: bool },
    Binary { op: String, left: Box<Ast>, right: Box<Ast> },
    Ternary { cond: Box<Ast>, then_e: Box<Ast>, else_e: Box<Ast> },
}

/// 动态表达式树最大深度（迭代遍历，校验阶段自身不消耗调用栈）。
pub(super) fn ast_depth(root: &Ast) -> u32 {
    let mut max = 0u32;
    let mut stack: Vec<(&Ast, u32)> = vec![(root, 1)];
    while let Some((node, depth)) = stack.pop() {
        max = max.max(depth);
        match node {
            Ast::Var(var) => {
                stack.extend(var.indices.iter().map(|child| (child, depth + 1)));
            }
            Ast::FuncCall { args, .. } => {
                stack.extend(args.iter().map(|child| (child, depth + 1)));
            }
            Ast::Unary { operand, .. } | Ast::IncDec { operand, .. } => {
                stack.push((operand, depth + 1));
            }
            Ast::Binary { left, right, .. } => {
                stack.push((left, depth + 1));
                stack.push((right, depth + 1));
            }
            Ast::Ternary { cond, then_e, else_e } => {
                stack.push((cond, depth + 1));
                stack.push((then_e, depth + 1));
                stack.push((else_e, depth + 1));
            }
            Ast::Int(_) | Ast::Str(_) => {}
        }
    }
    max
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Tok {
    Ident(String),
    Int(i64),
    Str(String),
    Op(String),
    LParen,
    RParen,
    Comma,
    Colon,
}

/// 官方标识符不是「Unicode 字母数字」而是**除终止符外的任意字符序列**
/// （Kotlin `LexicalAnalyzer.kt:41 IDENT_TERMINATORS`；`readSingleIdentifier` 截到首个
/// 终止符）。动态 GETVAR 与静态词法器共用同一字符集，不再用 `is_alphabetic` 另立窄口径。
pub(super) fn ident_cont(c: char) -> bool {
    !matches!(
        c,
        '\n' | '\r' | ' ' | '\u{3000}' | '.' | '+' | '-' | '*' | '/' | '%' | '=' | '!' | '<'
            | '>' | '|' | '&' | '^' | '~' | '?' | '#' | ')' | '}' | ']' | ',' | ':' | '(' | '{'
            | '[' | '\\' | '$' | '\'' | '"' | '@' | ';' | '\t'
    )
}
pub(super) fn ident_start(c: char) -> bool {
    ident_cont(c) && !c.is_ascii_digit()
}

/// 词法：对齐 ERB 表达式字符串常用面。数字支持十进制/0x/0b；字符串支持 `\\ \" \n \r \t`。
/// `;` 或换行（EoL）结束表达式；不可识别字符直接词法错误（由调用方加 `函数 GETVAR：`）。
pub(super) fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' || c == '\r' || c == ';' {
            break;
        }
        if c == ' ' || c == '\t' || c == '\u{3000}' {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            let (radix, digits_at) = if c == '0' && i + 1 < chars.len() {
                match chars[i + 1] {
                    'x' | 'X' => (16, start + 2),
                    'b' | 'B' => (2, start + 2),
                    _ => (10, start),
                }
            } else {
                (10, start)
            };
            i = digits_at;
            let digits_start = i;
            while i < chars.len()
                && (chars[i].is_digit(radix) || chars[i] == '_')
            {
                i += 1;
            }
            if i == digits_start {
                return Err(format!("无法解释的数值字面量 '{}'", chars[start..i.min(chars.len())].iter().collect::<String>()));
            }
            let text: String = chars[digits_start..i].iter().filter(|&&ch| ch != '_').collect();
            let v = i64::from_str_radix(&text, radix)
                .map_err(|_| "整数值超出范围".to_string())?;
            out.push(Tok::Int(v));
            continue;
        }
        if c == '"' {
            i += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < chars.len() {
                let ch = chars[i];
                if ch == '"' {
                    i += 1;
                    closed = true;
                    break;
                }
                if ch == '\\' && i + 1 < chars.len() {
                    let n = chars[i + 1];
                    i += 2;
                    match n {
                        'n' => s.push('\n'),
                        'r' => s.push('\r'),
                        't' => s.push('\t'),
                        '"' => s.push('"'),
                        '\\' => s.push('\\'),
                        other => s.push(other),
                    }
                    continue;
                }
                s.push(ch);
                i += 1;
            }
            if !closed {
                return Err("未闭合的字符串".to_string());
            }
            out.push(Tok::Str(s));
            continue;
        }
        if ident_start(c) {
            let start = i;
            i += 1;
            while i < chars.len() && ident_cont(chars[i]) {
                i += 1;
            }
            out.push(Tok::Ident(chars[start..i].iter().collect()));
            continue;
        }
        match c {
            '(' => {
                out.push(Tok::LParen);
                i += 1;
                continue;
            }
            ')' => {
                out.push(Tok::RParen);
                i += 1;
                continue;
            }
            ',' => {
                out.push(Tok::Comma);
                i += 1;
                continue;
            }
            ':' => {
                out.push(Tok::Colon);
                i += 1;
                continue;
            }
            _ => {}
        }
        // 多字符运算符（最长匹配优先）。
        let two = if i + 1 < chars.len() {
            match (c, chars[i + 1]) {
                ('&', '&') => Some("&&"),
                ('|', '|') => Some("||"),
                ('^', '^') => Some("^^"),
                ('!', '&') => Some("!&"),
                ('!', '|') => Some("!|"),
                ('=', '=') => Some("=="),
                ('!', '=') => Some("!="),
                ('<', '=') => Some("<="),
                ('>', '=') => Some(">="),
                ('<', '<') => Some("<<"),
                ('>', '>') => Some(">>"),
                ('+', '+') => Some("++"),
                ('-', '-') => Some("--"),
                ('\'', '=') => Some("'="),
                _ => None,
            }
        } else {
            None
        };
        if let Some(op) = two {
            if matches!(
                op,
                "&&" | "||" | "^^" | "!&" | "!|" | "==" | "!=" | "<=" | ">=" | "<<" | ">>"
                    | "++" | "--" | "'="
            ) {
                out.push(Tok::Op(op.to_string()));
                i += 2;
                continue;
            }
        }
        if matches!(
            c,
            '+' | '-' | '*' | '/' | '%' | '&' | '|' | '^' | '~' | '!' | '<' | '>' | '='
                | '?' | '#' | '@' | '.' | '[' | ']'
        ) {
            out.push(Tok::Op(c.to_string()));
            i += 1;
            continue;
        }
        return Err(format!("无法识别的字符 '{c}'"));
    }
    Ok(out)
}

pub(super) struct Parser<'a, S: FlatStmtSource> {
    exec: &'a KernelExec<S>,
    toks: Vec<Tok>,
    pos: usize,
    depth: u32,
    /// `parse_bin` 自身的递归深度（三目右支会递归回到同一优先级）。
    parse_depth: u32,
    /// [W25-L1] 当前正在解析的变量下标所属 owner（顶层变量）。
    /// 下标位的裸标识符按 C# `reduceIdentifier` 回落为关键字字符串下标，
    /// 不得编成零参用户函数调用（否则 `CSTR:1:FIRSTTIME` 会递归自调至栈溢出）。
    index_owner: Option<VarInfo>,
}

impl<'a, S: FlatStmtSource> Parser<'a, S> {
    pub(super) fn new(exec: &'a KernelExec<S>, toks: Vec<Tok>) -> Self {
        Self { exec, toks, pos: 0, depth: 0, parse_depth: 0, index_owner: None }
    }
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn bump(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }
    fn peek_op(&self, s: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(o)) if o == s)
    }
    fn peek_kind(&self, k: &Tok) -> bool {
        self.peek() == Some(k)
    }
    fn tok_text(t: &Tok) -> String {
        match t {
            Tok::Ident(s) => s.clone(),
            Tok::Int(v) => v.to_string(),
            Tok::Str(_) => "字符串".to_string(),
            Tok::Op(s) => s.clone(),
            Tok::LParen => "(".to_string(),
            Tok::RParen => ")".to_string(),
            Tok::Comma => ",".to_string(),
            Tok::Colon => ":".to_string(),
        }
    }

    pub(super) fn parse_top(&mut self) -> Result<Option<Ast>, String> {
        if self.peek().is_none() {
            return Ok(None);
        }
        let ast = self.parse_bin(0)?;
        if let Some(t) = self.peek().cloned() {
            return match &t {
                Tok::Op(o) if o == "#" => Err("'#' 之前缺少 '?'".to_string()),
                Tok::Op(o) if o == "=" || o == "'=" => Err("表达式中不允许 '='".to_string()),
                _ => Err(format!("不该出现的符号 '{}'", Self::tok_text(&t))),
            };
        }
        if ast_depth(&ast) > self.exec.cfg().max_expr_depth.max(1) {
            return Err("表达式嵌套过深".to_string());
        }
        Ok(Some(ast))
    }

    fn parse_bin(&mut self, min_bp: u16) -> Result<Ast, String> {
        self.parse_depth += 1;
        if self.parse_depth > 128 {
            self.parse_depth -= 1;
            return Err("表达式嵌套过深".to_string());
        }
        let result = self.parse_bin_inner(min_bp);
        self.parse_depth -= 1;
        result
    }

    fn check_depth(&self, ast: &Ast) -> Result<(), String> {
        if ast_depth(ast) > self.exec.cfg().max_expr_depth.max(1) {
            Err("表达式嵌套过深".to_string())
        } else {
            Ok(())
        }
    }

    fn parse_bin_inner(&mut self, min_bp: u16) -> Result<Ast, String> {
        let mut lhs = self.parse_prefix()?;
        loop {
            // 后置 ++ / --（后置一元绑定最紧）。
            if self.peek_op("++") || self.peek_op("--") {
                let op = match self.bump() {
                    Some(Tok::Op(o)) => o,
                    _ => unreachable!(),
                };
                let delta = if op == "++" { 1 } else { -1 };
                lhs = Ast::IncDec { operand: Box::new(lhs), delta, prefix: false };
                self.check_depth(&lhs)?;
                continue;
            }
            let tok = match self.peek() {
                Some(t) => t.clone(),
                None => break,
            };
            let Tok::Op(op) = &tok else { break };
            if op == "?" {
                if 0x05 < min_bp {
                    break;
                }
                self.bump();
                let then_e = self.parse_bin(0)?;
                if !self.peek_op("#") {
                    return Err("'?' 后缺少 '#'".to_string());
                }
                self.bump();
                let else_e = self.parse_bin(0x05)?;
                lhs = Ast::Ternary {
                    cond: Box::new(lhs),
                    then_e: Box::new(then_e),
                    else_e: Box::new(else_e),
                };
                self.check_depth(&lhs)?;
                continue;
            }
            let Some(bp) = infix_bp(op) else { break };
            if bp < min_bp {
                break;
            }
            self.bump();
            let rhs = self.parse_bin(bp + 1)?;
            lhs = Ast::Binary { op: op.clone(), left: Box::new(lhs), right: Box::new(rhs) };
            self.check_depth(&lhs)?;
        }
        Ok(lhs)
    }

    fn parse_prefix(&mut self) -> Result<Ast, String> {
        self.depth += 1;
        if self.depth > 128 {
            self.depth -= 1;
            return Err("表达式嵌套过深".to_string());
        }
        let r = self.parse_prefix_inner();
        self.depth -= 1;
        r
    }

    fn parse_prefix_inner(&mut self) -> Result<Ast, String> {
        let tok = self.bump().ok_or_else(|| "无法解释为表达式".to_string())?;
        match tok {
            Tok::Int(v) => Ok(Ast::Int(v)),
            Tok::Str(s) => Ok(Ast::Str(s)),
            Tok::LParen => {
                if self.peek_kind(&Tok::RParen) {
                    return Err("括号内缺少表达式".to_string());
                }
                let e = self.parse_bin(0)?;
                if !matches!(self.bump(), Some(Tok::RParen)) {
                    return Err("未闭合的小括号".to_string());
                }
                Ok(e)
            }
            Tok::Ident(name) => self.parse_after_ident(name),
            Tok::Op(op) if op == "+" || op == "-" || op == "!" || op == "~" => {
                let operand = self.parse_bin(0x100)?;
                let ch = op.chars().next().unwrap_or('+');
                Ok(Ast::Unary { op: ch, operand: Box::new(operand) })
            }
            Tok::Op(op) if op == "++" || op == "--" => {
                let operand = self.parse_bin(0x100)?;
                let delta = if op == "++" { 1 } else { -1 };
                Ok(Ast::IncDec { operand: Box::new(operand), delta, prefix: true })
            }
            Tok::RParen => Err("不该出现的符号 ')'".to_string()),
            Tok::Op(op) if op == "=" || op == "'=" => Err("表达式中不允许 '='".to_string()),
            other => Err(format!("不该出现的符号 '{}'", Self::tok_text(&other))),
        }
    }

    fn parse_after_ident(&mut self, name: String) -> Result<Ast, String> {
        let mut has_at = false;
        if self.peek_op("@") {
            self.bump();
            has_at = true;
            match self.bump() {
                Some(Tok::Ident(_)) => {}
                _ => return Err("'@' 后缺少标识符".to_string()),
            }
        }
        if self.peek_op(".") {
            return Err("成员访问 '.' 未实现".to_string());
        }
        if self.peek_op("[") {
            return Err("不支持中括号形式的函数调用".to_string());
        }
        if let Some(info) = self.resolve_var(&name) {
            return self.parse_var_indices(info);
        }
        if has_at {
            return Err("@符号的非法用法".to_string());
        }
        // [W25-L1] 变量下标位的裸标识符（其后无 '('）：C# `ExpressionParser.cs:404-443`
        // 中裸函数引用（arguments==null）仅查 refmethodDic（`IdentifierDictionary.cs:540-547`），
        // 用户 #FUNCTIONS 不命中，随后经 ConstantData/关键字表回落为 SingleStrTerm。
        // 这里统一产出字符串下标，由 eval_indices 经 owner 关键字表解析为整数；
        // 带括号的真实调用仍走下方 is_function 分支。修复 `CSTR:1:FIRSTTIME` 被编成
        // 零参 FIRSTTIME() 而在 GETVARS 求值期无限自调（Exec/StackOverflow，step34）。
        if self.index_owner.is_some() && !self.peek_kind(&Tok::LParen) {
            return Ok(Ast::Str(name));
        }
        if self.is_function(&name) {
            let args = if self.peek_kind(&Tok::LParen) {
                self.bump();
                self.parse_args()?
            } else {
                Vec::new()
            };
            return Ok(Ast::FuncCall { name, args });
        }
        if name.eq_ignore_ascii_case("TO") {
            return Err("不合法的 TO".to_string());
        }
        if name.eq_ignore_ascii_case("IS") {
            return Err("不合法的 IS".to_string());
        }
        Err(format!("未定义的标识符 '{name}'"))
    }

    fn parse_args(&mut self) -> Result<Vec<Ast>, String> {
        let mut args = Vec::new();
        if self.peek_kind(&Tok::RParen) {
            self.bump();
            return Ok(args);
        }
        loop {
            match self.peek() {
                None => return Err("未闭合的小括号".to_string()),
                Some(Tok::RParen) => return Err("不该出现的符号 ')'".to_string()),
                _ => {}
            }
            let e = self.parse_bin(0)?;
            args.push(e);
            match self.bump() {
                Some(Tok::Comma) => continue,
                Some(Tok::RParen) => break,
                None => return Err("未闭合的小括号".to_string()),
                Some(other) => return Err(format!("不该出现的符号 '{}'", Self::tok_text(&other))),
            }
        }
        Ok(args)
    }

    fn is_function(&self, name: &str) -> bool {
        self.exec.image().resolve_function(name).is_some()
            || rusera_vm_builtins::resolve_id(name).is_some()
    }

    /// 变量/函数解析序（Kotlin `reduceIdentifier` + `runtimeFormResolver`）：
    /// 当前函数私有用户变量 → 全局用户变量（镜像 `NamedVarTable`）→ 特殊槽
    /// （LOCAL/LOCALS/ARG/ARGS/RESULT/COUNT）→ 系统具名变量（`SysVars`）→ 伪变量。
    fn resolve_var(&self, raw: &str) -> Option<VarInfo> {
        let fn_id = self.exec.frames.last().map(|f| f.fn_id).unwrap_or(u32::MAX);
        match self.exec.image().named_user_var(raw, fn_id) {
            NamedVarLookup::Found(nv) => {
                let slot = match nv.kind {
                    VAR_LOCAL_INT | VAR_LOCAL_STR => UserSlot::Local,
                    VAR_GLOBAL_INT | VAR_GLOBAL_STR => UserSlot::Global,
                    _ => {
                        return Some(VarInfo {
                            name: raw.to_string(),
                            dim: 0,
                            is_chara: false,
                            target: Target::Unsupported(format!("用户变量 {raw} 的寻址类别 {} 未支持", nv.kind)),
                        })
                    }
                };
                let is_str = nv.is_str || nv.kind == VAR_LOCAL_STR || nv.kind == VAR_GLOBAL_STR;
                return Some(VarInfo {
                    name: raw.to_string(),
                    dim: nv.rank,
                    is_chara: false,
                    target: Target::User { slot, base: nv.base, len: nv.len, dims: nv.dims, rank: nv.rank, is_str },
                });
            }
            NamedVarLookup::Unsupported(reason) => {
                return Some(VarInfo {
                    name: raw.to_string(),
                    dim: 0,
                    is_chara: false,
                    target: Target::Unsupported(reason),
                })
            }
            NamedVarLookup::Missing => {}
        }
        let up = upper_ident(raw);
        let special = match up.as_str() {
            "LOCAL" => Some(Target::LocalInt),
            "LOCALS" => Some(Target::LocalStr),
            "ARG" => Some(Target::ArgInt),
            "ARGS" => Some(Target::ArgStr),
            "RESULT" => Some(Target::Result),
            "COUNT" => Some(Target::Count),
            _ => None,
        };
        if let Some(target) = special {
            return Some(VarInfo { name: up, dim: 1, is_chara: false, target });
        }
        if let Some(id) = self.exec.sys.resolve(raw) {
            let Some(def) = self.exec.sys.def(id) else { return None };
            let name = def.name.clone();
            let dim = def.rank;
            let is_chara = def.is_chara();
            let ty = match def.typ {
                VarType::Int => Ty::Int,
                VarType::Str => Ty::Str,
                other => {
                    return Some(VarInfo {
                        name: name.clone(),
                        dim,
                        is_chara,
                        target: Target::Unsupported(format!("变量 {name} 的类型 {other:?} 目前未在 GETVAR 中支持")),
                    })
                }
            };
            let target = if ty == Ty::Str { Target::SysStr { id } } else { Target::SysInt { id } };
            return Some(VarInfo { name, dim, is_chara, target });
        }
        if let Some(p) = self.exec.sys.resolve_pseudo(raw) {
            let dim = p.arity() as u8;
            let name = p.name().to_string();
            return Some(VarInfo { name, dim, is_chara: false, target: Target::Pseudo(p) });
        }
        None
    }

    /// Kotlin `reduceVariable` + `reduceVariableArgument`（单 term 下标，不含顶层二元运算符）。
    fn parse_var_indices(&mut self, info: VarInfo) -> Result<Ast, String> {
        // 下标解析期间把 owner 传给 parse_after_ident，使裸标识符按下标关键字回落；
        // 嵌套下标变量解析后恢复外层 owner（解析失败时 Parser 即丢弃，无需恢复）。
        let prev_owner = self.index_owner.replace(info.clone());
        let mut ps: Vec<Option<Ast>> = Vec::new();
        while self.peek_kind(&Tok::Colon) {
            if ps.len() >= 3 {
                self.index_owner = prev_owner;
                return Err(format!("变量 {} 的下标过多", info.name));
            }
            self.bump();
            if matches!(
                self.peek(),
                None | Some(Tok::Colon) | Some(Tok::Comma) | Some(Tok::RParen)
            ) {
                self.index_owner = prev_owner;
                return Err("缺少 ':' 后的参数".to_string());
            }
            let e = self.parse_index_term()?;
            ps.push(Some(e));
        }
        self.index_owner = prev_owner;
        let p1 = ps.get(0).cloned().flatten();
        let p2 = ps.get(1).cloned().flatten();
        let p3 = ps.get(2).cloned().flatten();
        self.build_var(info, p1, p2, p3)
    }

    fn parse_index_term(&mut self) -> Result<Ast, String> {
        // 变量下标参数是 single-pass term（Kotlin `Parser.reduceTerm(singlePass=true)`）：
        // 裸下标之后不得把 `++/--` 吞给下标字面量。例如 `A:0++` 必须解析为
        // `(A:0)++` 而不是 `A:(0++)`；括号内的 `A:(B++)` 仍由 parse_prefix 的括号分支
        // 递归完整解析，后置运算符交由外层 parse_bin 绑定到整个变量项。
        self.parse_prefix()
    }

    /// Kotlin `buildVariableTerm`（Parser.kt:616-703，systemNoTarget=false、compatiRAND=false）。
    fn build_var(
        &self,
        info: VarInfo,
        p1: Option<Ast>,
        p2: Option<Ast>,
        p3: Option<Ast>,
    ) -> Result<Ast, String> {
        let name = info.name.clone();
        let mut no_arg = false;
        let is_rand = name.eq_ignore_ascii_case("RAND");
        let indices: Vec<Ast> = if info.is_chara {
            match info.dim {
                2 => {
                    if p1.is_none() && p2.is_none() && p3.is_none() {
                        no_arg = true;
                        Vec::new()
                    } else if p1.is_none() || p2.is_none() || p3.is_none() {
                        return Err(format!("变量 {name} 的下标不能省略"));
                    } else {
                        vec![p1.unwrap(), p2.unwrap(), p3.unwrap()]
                    }
                }
                1 => {
                    if p3.is_some() {
                        return Err(format!("变量 {name} 的下标过多"));
                    }
                    let mut a1 = p1;
                    let mut a2 = p2;
                    if a2.is_none() {
                        let a2v = a1.clone().unwrap_or(Ast::Int(0));
                        a2 = Some(a2v);
                        a1 = Some(Ast::Int(0)); // TARGET:0
                    }
                    vec![a1.unwrap(), a2.unwrap()]
                }
                _ => {
                    if p2.is_some() {
                        return Err(format!("变量 {name} 的下标过多"));
                    }
                    let a1 = p1.unwrap_or(Ast::Int(0)); // TARGET:0
                    vec![a1]
                }
            }
        } else {
            match info.dim {
                3 => {
                    if p1.is_none() && p2.is_none() && p3.is_none() {
                        no_arg = true;
                        Vec::new()
                    } else if p1.is_none() || p2.is_none() || p3.is_none() {
                        return Err(format!("变量 {name} 的下标不能省略"));
                    } else {
                        vec![p1.unwrap(), p2.unwrap(), p3.unwrap()]
                    }
                }
                2 => {
                    if p1.is_none() && p2.is_none() && p3.is_none() {
                        no_arg = true;
                        Vec::new()
                    } else if p1.is_none() || p2.is_none() {
                        return Err(format!("变量 {name} 的下标不能省略"));
                    } else if p3.is_some() {
                        return Err(format!("变量 {name} 的下标过多"));
                    } else {
                        vec![p1.unwrap(), p2.unwrap()]
                    }
                }
                1 => {
                    if p2.is_some() {
                        return Err(format!("变量 {name} 的下标过多"));
                    }
                    let a1 = match p1 {
                        Some(a) => a,
                        None => {
                            if is_rand {
                                return Err("RAND省略了一个参数".to_string());
                            }
                            Ast::Int(0)
                        }
                    };
                    if is_rand {
                        if let Ast::Int(0) = a1 {
                            return Err("RAND有一个参数为0".to_string());
                        }
                    }
                    vec![a1]
                }
                _ => {
                    if p1.is_some() {
                        return Err(format!("变量 {name} 不带下标"));
                    }
                    Vec::new()
                }
            }
        };
        Ok(Ast::Var(VarNode { name: info.name, target: info.target, indices, is_no_arg: no_arg }))
    }
}

pub(super) fn infix_bp(op: &str) -> Option<u16> {
    Some(match op {
        "&&" | "||" | "^^" | "!&" | "!|" => 0x40,
        "&" | "|" | "^" => 0x50,
        "==" | "!=" => 0x60,
        ">" | "<" | ">=" | "<=" => 0x65,
        "<<" | ">>" => 0x70,
        "+" | "-" => 0x80,
        "*" | "/" | "%" => 0x90,
        _ => return None,
    })
}
